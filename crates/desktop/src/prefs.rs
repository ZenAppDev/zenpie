//! Desktop UI preference persistence (`~/.zenpie/config/desktop.json`).
//!
//! Persists theme preset, appearance mode (`system` | `light` | `dark`), dynamic accent,
//! custom UI/Mono fonts, text scale (`0.90..=1.25`), window geometry (clamped across displays),
//! sidebar collapse state, privacy masking (`hide_accounts`), close-to-tray behavior, last page,
//! plugin tabs, federation scope, and MasterDetail selections.
//!
//! Corrupt JSON files are quarantined to `desktop.json.corrupt.<unix_ts>` and safely fall back
//! to defaults. Legacy `schema_version = 1` files (`theme: "light"|"dark"|"system"`) migrate
//! cleanly without losing user preference.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::shell::{CapabilityPlugin, PageId, PluginTab};
use crate::tokens::{
    AccentPreset, AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset,
    clamp_text_scale, size,
};

/// Config file name under `<config>/desktop.json`.
pub const DESKTOP_PREFS_FILE: &str = "desktop.json";

/// Current persisted schema version (`1` = legacy light/dark only, `2` = Material 3 theme engine).
pub const CURRENT_PREFS_SCHEMA: u32 = 2;

/// Persisted window geometry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowPrefs {
    /// Top-left X coordinate (`None` = centered on primary display).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,
    /// Top-left Y coordinate (`None` = centered on primary display).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
    /// Window width in logical pixels.
    #[serde(default = "default_width")]
    pub width: f32,
    /// Window height in logical pixels.
    #[serde(default = "default_height")]
    pub height: f32,
    /// Whether the window is maximized.
    #[serde(default)]
    pub maximized: bool,
}

fn default_width() -> f32 {
    size::DEFAULT_WINDOW.0
}

fn default_height() -> f32 {
    size::DEFAULT_WINDOW.1
}

impl Default for WindowPrefs {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: size::DEFAULT_WINDOW.0,
            height: size::DEFAULT_WINDOW.1,
            maximized: false,
        }
    }
}

impl WindowPrefs {
    /// Smoothly upgrade an untouched legacy `1240x800` default window to the current default size.
    pub fn upgrade_legacy_default(&mut self) {
        if self.x.is_none()
            && self.y.is_none()
            && !self.maximized
            && (self.width - size::LEGACY_DEFAULT_WINDOW.0).abs() < 1.0
            && (self.height - size::LEGACY_DEFAULT_WINDOW.1).abs() < 1.0
        {
            self.width = size::DEFAULT_WINDOW.0;
            self.height = size::DEFAULT_WINDOW.1;
        }
    }

    /// Clamp window bounds against connected displays `[(x, y, w, h)]` so disconnected external
    /// monitors never leave the window off-screen.
    pub fn clamp_to_displays(&mut self, displays: &[(f32, f32, f32, f32)]) {
        self.width = self.width.max(size::MIN_WINDOW.0);
        self.height = self.height.max(size::MIN_WINDOW.1);
        if displays.is_empty() {
            return;
        }
        let (Some(x), Some(y)) = (self.x, self.y) else {
            let (_, _, dw, dh) = displays[0];
            let max_w = (dw - 40.0).max(size::MIN_WINDOW.0);
            let max_h = (dh - 40.0).max(size::MIN_WINDOW.1);
            self.width = self.width.min(max_w);
            self.height = self.height.min(max_h);
            return;
        };
        let visible = displays.iter().any(|&(dx, dy, dw, dh)| {
            let right = x + self.width;
            let bottom = y + self.height;
            right > dx + 60.0 && x < dx + dw - 60.0 && bottom > dy + 40.0 && y < dy + dh - 40.0
        });
        if !visible {
            let (dx, dy, dw, dh) = displays[0];
            self.width = self.width.min((dw - 40.0).max(size::MIN_WINDOW.0));
            self.height = self.height.min((dh - 40.0).max(size::MIN_WINDOW.1));
            self.x = Some(dx + ((dw - self.width) * 0.5).max(0.0));
            self.y = Some(dy + ((dh - self.height) * 0.5).max(0.0));
        }
    }
}

/// Persisted desktop UI preferences (`~/.zenpie/config/desktop.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopPrefs {
    /// Persisted schema version (`1` for legacy configs, `2` for current configs).
    #[serde(default = "legacy_schema_fallback")]
    pub schema_version: u32,
    /// Legacy theme field (`light` | `dark` | `system`), kept in sync for backward compatibility.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Selected curated Material 3 / frosted glass / gradient theme preset.
    #[serde(default)]
    pub theme_preset: ThemePreset,
    /// Appearance polarity (`system` | `light` | `dark`).
    #[serde(default)]
    pub appearance_mode: AppearanceMode,
    /// Selected Google Material dynamic accent.
    #[serde(default)]
    pub accent: AccentPreset,
    /// Optional custom UI sans font family (`None` uses platform-smart default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_font: Option<String>,
    /// Optional custom monospace font family (`None` uses platform-smart default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mono_font: Option<String>,
    /// UI text scale multiplier (`0.90..=1.25`, default `1.0`).
    #[serde(default = "default_text_scale")]
    pub text_scale: f32,
    /// Hide window to system tray on close instead of terminating the app (default `true`).
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
    /// Disable UI entrance and slide transitions for reduced-motion preference (default `false`).
    #[serde(default)]
    pub reduce_motion: bool,
    /// Privacy toggle: mask account emails, provider labels, and sensitive identifiers.
    #[serde(default)]
    pub hide_accounts: bool,
    /// Window size, position, and maximized flag.
    #[serde(default)]
    pub window: WindowPrefs,
    /// User preference to collapse the navigation drawer into a 64px icon rail.
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Last active page key (e.g. `overview`, `providers`, `settings:appearance`).
    #[serde(default = "default_page")]
    pub last_page: String,
    /// Legacy Plugin Center segmented tab (`0..=2`, default `1` = installed).
    #[serde(default = "default_plugin_tab")]
    pub plugin_center_tab: usize,
    /// Plugin Center category tab (`All / Provider / Agent / Middleware / Observer / Catalog`).
    #[serde(default)]
    pub plugin_filter_tab: PluginTab,
    /// Last active federation scope (`federation_all` or `node:<id>`).
    #[serde(default = "default_scope")]
    pub last_scope: String,
    /// Last selected MasterDetail entry ID per plugin/page.
    #[serde(default)]
    pub selections: BTreeMap<String, String>,
    /// Last selected filter index per page.
    #[serde(default)]
    pub filters: BTreeMap<String, usize>,
}

fn legacy_schema_fallback() -> u32 {
    1
}

fn default_theme() -> String {
    "light".into()
}

fn default_text_scale() -> f32 {
    DEFAULT_TEXT_SCALE
}

fn default_close_to_tray() -> bool {
    true
}

fn default_page() -> String {
    "overview".into()
}

fn default_plugin_tab() -> usize {
    1
}

fn default_scope() -> String {
    "federation_all".into()
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_PREFS_SCHEMA,
            theme: default_theme(),
            theme_preset: ThemePreset::GoogleLight,
            appearance_mode: AppearanceMode::Light,
            accent: AccentPreset::GoogleBlue,
            ui_font: None,
            mono_font: None,
            text_scale: DEFAULT_TEXT_SCALE,
            close_to_tray: true,
            reduce_motion: false,
            hide_accounts: false,
            window: WindowPrefs::default(),
            sidebar_collapsed: false,
            last_page: default_page(),
            plugin_center_tab: default_plugin_tab(),
            plugin_filter_tab: PluginTab::All,
            last_scope: default_scope(),
            selections: BTreeMap::new(),
            filters: BTreeMap::new(),
        }
    }
}

impl DesktopPrefs {
    /// Load from `<config_dir>/desktop.json`, migrating legacy schema v1 configs and quarantining
    /// corrupted files as `desktop.json.corrupt.<ts>`.
    pub fn load(config_dir: &Path) -> (Self, Option<PathBuf>) {
        let path = config_dir.join(DESKTOP_PREFS_FILE);
        let (mut prefs, quarantined) = zenpie_x::load_json_or_quarantine::<Self>(&path);
        prefs.migrate_and_normalize();
        (prefs, quarantined)
    }

    /// Migrate legacy `schema_version = 1` fields and sanitize clamped values.
    pub fn migrate_and_normalize(&mut self) {
        if self.schema_version < CURRENT_PREFS_SCHEMA {
            match self.theme.trim().to_ascii_lowercase().as_str() {
                "dark" => {
                    if self.theme_preset == ThemePreset::GoogleLight {
                        self.theme_preset = ThemePreset::GoogleDark;
                    }
                    self.appearance_mode = AppearanceMode::Dark;
                }
                "system" => {
                    self.appearance_mode = AppearanceMode::System;
                }
                _ => {
                    if let Some(parsed) = ThemePreset::parse(&self.theme) {
                        self.theme_preset = parsed;
                        self.appearance_mode = if parsed.is_dark() {
                            AppearanceMode::Dark
                        } else {
                            AppearanceMode::Light
                        };
                    } else {
                        self.theme_preset = ThemePreset::GoogleLight;
                        self.appearance_mode = AppearanceMode::Light;
                    }
                }
            }
            self.schema_version = CURRENT_PREFS_SCHEMA;
        }
        self.text_scale = clamp_text_scale(self.text_scale);
        self.ui_font = self
            .ui_font
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.mono_font = self
            .mono_font
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if self.plugin_center_tab > 2 {
            self.plugin_center_tab = default_plugin_tab();
        }
        self.window.upgrade_legacy_default();
        self.sync_legacy_theme_field();
    }

    /// Atomically write to `<config_dir>/desktop.json`.
    pub fn save(&self, config_dir: &Path) -> std::io::Result<()> {
        let mut copy = self.clone();
        copy.schema_version = CURRENT_PREFS_SCHEMA;
        copy.text_scale = clamp_text_scale(copy.text_scale);
        copy.sync_legacy_theme_field();
        let bytes = serde_json::to_vec_pretty(&copy)
            .map_err(|e| std::io::Error::other(format!("序列化 desktop.json 失败：{e}")))?;
        zenpie_x::atomic_write(&config_dir.join(DESKTOP_PREFS_FILE), &bytes)
    }

    /// Keep legacy `"theme"` field synchronized with `appearance_mode` / `theme_preset`.
    fn sync_legacy_theme_field(&mut self) {
        self.theme = match self.appearance_mode {
            AppearanceMode::System => "system".into(),
            AppearanceMode::Dark => "dark".into(),
            AppearanceMode::Light => {
                if self.theme_preset.is_dark() {
                    "dark".into()
                } else {
                    "light".into()
                }
            }
        };
    }

    /// Resolve binary [`ThemeMode`] for early startup (`main.rs`) and compatibility callers.
    pub fn theme_mode(&self) -> ThemeMode {
        match self.appearance_mode {
            AppearanceMode::Dark => ThemeMode::Dark,
            AppearanceMode::Light => ThemeMode::Light,
            AppearanceMode::System => {
                if self.theme_preset.is_dark() {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                }
            }
        }
    }

    /// Update theme from legacy binary [`ThemeMode`], preserving frosted/gradient preset families.
    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        let dark = mode == ThemeMode::Dark;
        self.theme_preset = self.theme_preset.with_polarity(dark);
        self.appearance_mode = mode.appearance_mode();
        self.sync_legacy_theme_field();
    }

    /// Select a curated [`ThemePreset`], updating polarity for explicitly light/dark presets while
    /// preserving the current [`AppearanceMode`] for dual-polarity ambient gradient presets.
    pub fn set_theme_preset(&mut self, preset: ThemePreset) {
        self.theme_preset = preset;
        match preset {
            ThemePreset::GoogleDark
            | ThemePreset::EspressoDark
            | ThemePreset::MidnightNord
            | ThemePreset::FrostedObsidian => {
                self.appearance_mode = AppearanceMode::Dark;
            }
            ThemePreset::GoogleLight
            | ThemePreset::WarmPaper
            | ThemePreset::NordicFrost
            | ThemePreset::FrostedLight => {
                self.appearance_mode = AppearanceMode::Light;
            }
            ThemePreset::AuroraGlass
            | ThemePreset::MistGradient
            | ThemePreset::SunsetGlass
            | ThemePreset::SakuraGlass => {
                // Keep existing Light / Dark / System polarity intact for dual-polarity gradients.
            }
        }
        self.sync_legacy_theme_field();
    }

    /// Set appearance mode (`system` | `light` | `dark`) and adapt paired light/dark presets.
    pub fn set_appearance_mode(&mut self, mode: AppearanceMode) {
        self.appearance_mode = mode;
        match mode {
            AppearanceMode::Light => self.theme_preset = self.theme_preset.with_polarity(false),
            AppearanceMode::Dark => self.theme_preset = self.theme_preset.with_polarity(true),
            AppearanceMode::System => {}
        }
        self.sync_legacy_theme_field();
    }

    /// Resolve the active Material 3 [`Palette`] given current OS dark polarity.
    pub fn resolve_palette(&self, system_is_dark: bool) -> Palette {
        let dark = self
            .appearance_mode
            .resolve_dark(self.theme_preset, system_is_dark);
        Palette::resolve(self.theme_preset, self.accent, dark)
    }

    /// Record the last visited page.
    pub fn set_last_page(&mut self, page: &PageId) {
        self.last_page = format_page_id(page);
    }

    /// Restore the last visited page; falls back to `Overview` if pointing to an inactive capability.
    pub fn resolve_page(&self, active_capabilities: &[CapabilityPlugin]) -> PageId {
        let mcp_enabled = active_capabilities.iter().any(|c| c.slot == "mcp");
        let skills_enabled = active_capabilities.iter().any(|c| c.slot == "skills");
        self.resolve_page_with_flags(active_capabilities, mcp_enabled, skills_enabled)
    }

    /// Restore the last visited page using authoritative `mcp_enabled` / `skills_enabled` flags.
    pub fn resolve_page_with_flags(
        &self,
        active_capabilities: &[CapabilityPlugin],
        mcp_enabled: bool,
        skills_enabled: bool,
    ) -> PageId {
        match PageId::parse(&self.last_page) {
            Some(PageId::Mcp) => {
                if mcp_enabled {
                    PageId::Mcp
                } else {
                    PageId::Overview
                }
            }
            Some(PageId::Skills) => {
                if skills_enabled {
                    PageId::Skills
                } else {
                    PageId::Overview
                }
            }
            Some(PageId::Capability(id)) => {
                if active_capabilities.iter().any(|c| c.plugin_id == id) {
                    PageId::Capability(id)
                } else {
                    PageId::Overview
                }
            }
            Some(other) => other,
            None => PageId::Overview,
        }
    }
}

/// Format [`PageId`] into a stable persistence key (inverse of [`PageId::parse`]).
pub fn format_page_id(page: &PageId) -> String {
    page.as_key()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::SettingsSection;

    #[test]
    fn roundtrip_and_corrupt_recovery() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();
        assert_eq!(prefs.plugin_center_tab, 1);
        assert!(prefs.close_to_tray);
        assert_eq!(prefs.theme_preset, ThemePreset::GoogleLight);
        assert_eq!(prefs.accent, AccentPreset::GoogleBlue);
        assert!((prefs.text_scale - 1.0).abs() < f32::EPSILON);

        prefs.set_theme_preset(ThemePreset::AuroraGlass);
        prefs.accent = AccentPreset::Indigo;
        prefs.ui_font = Some("Inter".into());
        prefs.mono_font = Some("JetBrains Mono".into());
        prefs.text_scale = 1.15;
        prefs.close_to_tray = false;
        prefs.reduce_motion = true;
        prefs.hide_accounts = true;
        prefs.sidebar_collapsed = true;
        prefs.set_last_page(&PageId::Settings(SettingsSection::Appearance));
        prefs.plugin_center_tab = 0;
        prefs.plugin_filter_tab = PluginTab::Provider;
        prefs.save(tmp.path()).expect("save");

        let (loaded, quarantined) = DesktopPrefs::load(tmp.path());
        assert!(quarantined.is_none());
        assert_eq!(loaded.theme_preset, ThemePreset::AuroraGlass);
        assert_eq!(loaded.accent, AccentPreset::Indigo);
        assert_eq!(loaded.ui_font.as_deref(), Some("Inter"));
        assert_eq!(loaded.mono_font.as_deref(), Some("JetBrains Mono"));
        assert!((loaded.text_scale - 1.15).abs() < 0.001);
        assert!(!loaded.close_to_tray);
        assert!(loaded.reduce_motion);
        assert!(loaded.hide_accounts);
        assert!(loaded.sidebar_collapsed);
        assert_eq!(
            loaded.resolve_page(&[]),
            PageId::Settings(SettingsSection::Appearance)
        );
        assert_eq!(loaded.plugin_center_tab, 0);
        assert_eq!(loaded.plugin_filter_tab, PluginTab::Provider);

        // Corrupt JSON -> quarantined backup + safe default fallback
        std::fs::write(tmp.path().join(DESKTOP_PREFS_FILE), b"{broken").expect("corrupt");
        let (fallback, backup) = DesktopPrefs::load(tmp.path());
        assert!(backup.expect("backup").is_file());
        assert_eq!(fallback.theme_mode(), ThemeMode::Light);
        assert_eq!(fallback.theme_preset, ThemePreset::GoogleLight);
        assert!(fallback.close_to_tray);
        assert_eq!(fallback.plugin_center_tab, 1);
    }

    #[test]
    fn migrates_legacy_schema_v1_theme_field() {
        let tmp = tempfile::tempdir().expect("tmp");
        let legacy_dark = r#"{
            "schema_version": 1,
            "theme": "dark",
            "last_page": "models",
            "sidebar_collapsed": true
        }"#;
        std::fs::write(tmp.path().join(DESKTOP_PREFS_FILE), legacy_dark).expect("write legacy");
        let (loaded, quarantined) = DesktopPrefs::load(tmp.path());
        assert!(quarantined.is_none());
        assert_eq!(loaded.schema_version, CURRENT_PREFS_SCHEMA);
        assert_eq!(loaded.theme_preset, ThemePreset::GoogleDark);
        assert_eq!(loaded.appearance_mode, AppearanceMode::Dark);
        assert_eq!(loaded.theme_mode(), ThemeMode::Dark);
        assert_eq!(loaded.resolve_page(&[]), PageId::Providers);
        assert!(loaded.close_to_tray);
        assert!(loaded.sidebar_collapsed);

        let legacy_system = r#"{"schema_version": 1, "theme": "system"}"#;
        std::fs::write(tmp.path().join(DESKTOP_PREFS_FILE), legacy_system).expect("write system");
        let (sys_loaded, _) = DesktopPrefs::load(tmp.path());
        assert_eq!(sys_loaded.appearance_mode, AppearanceMode::System);
        assert!(sys_loaded.resolve_palette(true).is_dark());
        assert!(!sys_loaded.resolve_palette(false).is_dark());
    }

    #[test]
    fn clamps_offscreen_window_to_primary_display() {
        let mut win = WindowPrefs {
            x: Some(4000.0),
            y: Some(2000.0),
            width: 1200.0,
            height: 800.0,
            maximized: false,
        };
        win.clamp_to_displays(&[(0.0, 0.0, 1440.0, 900.0)]);
        let x = win.x.expect("clamped x");
        let y = win.y.expect("clamped y");
        assert!((0.0..1440.0).contains(&x));
        assert!((0.0..900.0).contains(&y));
    }

    #[test]
    fn inactive_capability_page_falls_back_to_overview() {
        let prefs = DesktopPrefs {
            last_page: "capability:mcp-hub".into(),
            ..DesktopPrefs::default()
        };
        assert_eq!(prefs.resolve_page(&[]), PageId::Overview);
        assert_eq!(prefs.resolve_page_with_flags(&[], true, false), PageId::Mcp);
        assert_eq!(
            prefs.resolve_page_with_flags(&[], false, true),
            PageId::Overview
        );
    }

    #[test]
    fn upgrades_untouched_legacy_window_default_and_clamps_to_small_display() {
        let mut legacy = WindowPrefs {
            x: None,
            y: None,
            width: size::LEGACY_DEFAULT_WINDOW.0,
            height: size::LEGACY_DEFAULT_WINDOW.1,
            maximized: false,
        };
        legacy.upgrade_legacy_default();
        assert_eq!(
            (legacy.width, legacy.height),
            size::DEFAULT_WINDOW,
            "untouched legacy window size should upgrade smoothly"
        );
        legacy.clamp_to_displays(&[(0.0, 0.0, 1536.0, 824.0)]);
        assert!(legacy.width <= 1496.0);
        assert!(legacy.height <= 784.0);

        let mut custom = WindowPrefs {
            x: Some(120.0),
            y: Some(80.0),
            width: size::LEGACY_DEFAULT_WINDOW.0,
            height: size::LEGACY_DEFAULT_WINDOW.1,
            maximized: false,
        };
        custom.upgrade_legacy_default();
        assert_eq!(
            (custom.width, custom.height),
            size::LEGACY_DEFAULT_WINDOW,
            "custom positioned window should not be rewritten"
        );
    }

    #[test]
    fn gradient_presets_preserve_appearance_mode_and_new_skins_roundtrip() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();

        // Explicit dark skins switch polarity to Dark
        prefs.set_theme_preset(ThemePreset::EspressoDark);
        assert_eq!(prefs.appearance_mode, AppearanceMode::Dark);
        assert!(prefs.resolve_palette(false).is_dark());

        // Switching to a gradient skin while in Dark mode preserves Dark polarity (no light flash!)
        for gradient in [
            ThemePreset::AuroraGlass,
            ThemePreset::MistGradient,
            ThemePreset::SunsetGlass,
            ThemePreset::SakuraGlass,
        ] {
            prefs.set_theme_preset(gradient);
            assert_eq!(prefs.theme_preset, gradient);
            assert_eq!(prefs.appearance_mode, AppearanceMode::Dark);
            assert!(prefs.resolve_palette(false).is_dark());
        }

        // System mode is also preserved for gradient skins
        prefs.set_appearance_mode(AppearanceMode::System);
        prefs.set_theme_preset(ThemePreset::SakuraGlass);
        assert_eq!(prefs.appearance_mode, AppearanceMode::System);
        assert!(prefs.resolve_palette(true).is_dark());
        assert!(!prefs.resolve_palette(false).is_dark());

        // Explicit light skin switches back to Light, and new skins/accents persist cleanly
        prefs.set_theme_preset(ThemePreset::WarmPaper);
        assert_eq!(prefs.appearance_mode, AppearanceMode::Light);
        prefs.set_appearance_mode(AppearanceMode::Dark);
        assert_eq!(prefs.theme_preset, ThemePreset::EspressoDark);
        prefs.set_theme_preset(ThemePreset::NordicFrost);
        assert_eq!(prefs.appearance_mode, AppearanceMode::Light);
        prefs.set_appearance_mode(AppearanceMode::Dark);
        assert_eq!(prefs.theme_preset, ThemePreset::MidnightNord);

        prefs.set_theme_preset(ThemePreset::SunsetGlass);
        prefs.accent = AccentPreset::Terracotta;
        prefs.save(tmp.path()).expect("save");

        let (loaded, quarantined) = DesktopPrefs::load(tmp.path());
        assert!(quarantined.is_none());
        assert_eq!(loaded.theme_preset, ThemePreset::SunsetGlass);
        assert_eq!(loaded.appearance_mode, AppearanceMode::Dark);
        assert_eq!(loaded.accent, AccentPreset::Terracotta);
    }
}
