//! Desktop UI preference persistence (`~/.zenpie/config/desktop.json`).
//!
//! Persists theme preset (`GraphiteLight` default per `ADR-0008`), appearance mode (`system` |
//! `light` | `dark`), dynamic accent (`Graphite` default), custom UI/Mono fonts, text scale
//! (`0.90..=1.25`), window geometry (clamped across displays), sidebar collapse state, privacy
//! masking (`hide_accounts`), close-to-tray behavior, last page, 2-axis plugin section/categories,
//! active workspace scope (`local` or `node:<id>`), and MasterDetail selections.
//!
//! Corrupt JSON files are quarantined to `desktop.json.corrupt.<unix_ts>` and safely fall back
//! to defaults.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::shell::{CapabilityPlugin, PageId, PluginCategory, PluginSection};
use crate::tokens::{
    AccentPreset, AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset,
    clamp_text_scale, size,
};

/// Config file name under `<config>/desktop.json`.
pub const DESKTOP_PREFS_FILE: &str = "desktop.json";

/// Current persisted schema version.
pub const CURRENT_PREFS_SCHEMA: u32 = 1;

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
    /// Persisted schema version.
    #[serde(default = "current_schema")]
    pub schema_version: u32,
    /// Selected curated theme preset (`GraphiteLight` default per `ADR-0008`).
    #[serde(default)]
    pub theme_preset: ThemePreset,
    /// Appearance polarity (`system` | `light` | `dark`).
    #[serde(default)]
    pub appearance_mode: AppearanceMode,
    /// Selected dynamic accent (`Graphite` default per `ADR-0008`).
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
    /// Primary Plugin Management section (`installed` | `marketplace`).
    #[serde(default)]
    pub plugin_section: PluginSection,
    /// Active category filter inside `已安装的插件`.
    #[serde(default)]
    pub installed_plugin_category: PluginCategory,
    /// Active category filter inside `插件市场`.
    #[serde(default)]
    pub marketplace_plugin_category: PluginCategory,
    /// Last active workspace target (`local` or `node:<id>`).
    #[serde(default = "default_scope")]
    pub last_scope: String,
    /// Last selected MasterDetail entry ID per plugin/page.
    #[serde(default)]
    pub selections: BTreeMap<String, String>,
    /// Last selected filter index per page.
    #[serde(default)]
    pub filters: BTreeMap<String, usize>,
    /// Custom display order of provider quota cards (`"{plugin_id}/{provider_id}"` or `provider_id`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_provider_order: Vec<String>,
    /// Hidden provider quota cards (`"{plugin_id}/{provider_id}"` or `provider_id`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_quota_providers: Vec<String>,
}

fn current_schema() -> u32 {
    CURRENT_PREFS_SCHEMA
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

fn default_scope() -> String {
    "local".into()
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_PREFS_SCHEMA,
            theme_preset: ThemePreset::GraphiteLight,
            appearance_mode: AppearanceMode::Light,
            accent: AccentPreset::Graphite,
            ui_font: None,
            mono_font: None,
            text_scale: DEFAULT_TEXT_SCALE,
            close_to_tray: true,
            reduce_motion: false,
            hide_accounts: false,
            window: WindowPrefs::default(),
            sidebar_collapsed: false,
            last_page: default_page(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            last_scope: default_scope(),
            selections: BTreeMap::new(),
            filters: BTreeMap::new(),
            quota_provider_order: Vec::new(),
            hidden_quota_providers: Vec::new(),
        }
    }
}

impl DesktopPrefs {
    /// Load from `<config_dir>/desktop.json`, quarantining corrupted files as `desktop.json.corrupt.<ts>`.
    pub fn load(config_dir: &Path) -> (Self, Option<PathBuf>) {
        let path = config_dir.join(DESKTOP_PREFS_FILE);
        let (mut prefs, quarantined) = zenpie_x::load_json_or_quarantine::<Self>(&path);
        prefs.normalize();
        (prefs, quarantined)
    }

    /// Sanitize clamped values and optional font names.
    pub fn normalize(&mut self) {
        self.schema_version = CURRENT_PREFS_SCHEMA;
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
        if self.last_scope.trim().is_empty() || self.last_scope == "federation_all" {
            self.last_scope = default_scope();
        }
        dedup_nonempty_keys(&mut self.quota_provider_order);
        dedup_nonempty_keys(&mut self.hidden_quota_providers);
    }

    /// Return whether a quota provider entry is hidden by user preferences.
    pub fn is_quota_provider_hidden(&self, plugin_id: &str, provider_id: &str) -> bool {
        let full = quota_provider_key(plugin_id, provider_id);
        let bare = provider_id.trim();
        self.hidden_quota_providers.iter().any(|k| {
            k.eq_ignore_ascii_case(&full) || (!bare.is_empty() && k.eq_ignore_ascii_case(bare))
        })
    }

    /// Toggle visibility of a quota provider card and return the new `is_hidden` state.
    pub fn toggle_quota_provider_hidden(&mut self, plugin_id: &str, provider_id: &str) -> bool {
        let full = quota_provider_key(plugin_id, provider_id);
        let bare = provider_id.trim();
        if self.is_quota_provider_hidden(plugin_id, provider_id) {
            self.hidden_quota_providers.retain(|k| {
                !k.eq_ignore_ascii_case(&full) && (bare.is_empty() || !k.eq_ignore_ascii_case(bare))
            });
            false
        } else {
            if !full.is_empty() {
                self.hidden_quota_providers.push(full);
            }
            dedup_nonempty_keys(&mut self.hidden_quota_providers);
            true
        }
    }

    /// Move a quota provider card earlier (`delta < 0`) or later (`delta > 0`) within `ordered_keys`.
    pub fn move_quota_provider(
        &mut self,
        ordered_keys: &[String],
        key: &str,
        delta: isize,
    ) -> bool {
        if delta == 0 || ordered_keys.len() < 2 {
            return false;
        }
        let mut next: Vec<String> = ordered_keys.to_vec();
        let Some(pos) = next.iter().position(|k| k.eq_ignore_ascii_case(key)) else {
            return false;
        };
        let target = pos.saturating_add_signed(delta).min(next.len() - 1);
        if target == pos {
            return false;
        }
        let item = next.remove(pos);
        next.insert(target, item);
        // Preserve any previously ordered keys not currently present in this snapshot.
        for existing in &self.quota_provider_order {
            if !next.iter().any(|k| k.eq_ignore_ascii_case(existing)) {
                next.push(existing.clone());
            }
        }
        dedup_nonempty_keys(&mut next);
        self.quota_provider_order = next;
        true
    }

    /// Restore default provider quota visibility and display order.
    pub fn reset_quota_provider_prefs(&mut self) {
        self.quota_provider_order.clear();
        self.hidden_quota_providers.clear();
    }

    /// Order and optionally filter quota items according to `quota_provider_order` and
    /// `hidden_quota_providers`. Newly discovered providers stay after custom-ordered ones in their
    /// original relative order.
    pub fn order_and_filter_quota_items<T>(
        &self,
        items: Vec<T>,
        include_hidden: bool,
        key_of: impl Fn(&T) -> (&str, &str),
    ) -> Vec<T> {
        let mut indexed: Vec<(usize, usize, T)> = items
            .into_iter()
            .enumerate()
            .filter_map(|(orig_idx, item)| {
                let (plugin_id, provider_id) = key_of(&item);
                if !include_hidden && self.is_quota_provider_hidden(plugin_id, provider_id) {
                    return None;
                }
                let rank = self
                    .quota_order_index(plugin_id, provider_id)
                    .unwrap_or(usize::MAX);
                Some((rank, orig_idx, item))
            })
            .collect();
        indexed.sort_by_key(|(rank, orig_idx, _)| (*rank, *orig_idx));
        indexed.into_iter().map(|(_, _, item)| item).collect()
    }

    fn quota_order_index(&self, plugin_id: &str, provider_id: &str) -> Option<usize> {
        let full = quota_provider_key(plugin_id, provider_id);
        let bare = provider_id.trim();
        self.quota_provider_order.iter().position(|k| {
            k.eq_ignore_ascii_case(&full) || (!bare.is_empty() && k.eq_ignore_ascii_case(bare))
        })
    }

    /// Atomically write to `<config_dir>/desktop.json`.
    pub fn save(&self, config_dir: &Path) -> std::io::Result<()> {
        let mut copy = self.clone();
        copy.schema_version = CURRENT_PREFS_SCHEMA;
        copy.text_scale = clamp_text_scale(copy.text_scale);
        let bytes = serde_json::to_vec_pretty(&copy)
            .map_err(|e| std::io::Error::other(format!("序列化 desktop.json 失败：{e}")))?;
        zenpie_x::atomic_write(&config_dir.join(DESKTOP_PREFS_FILE), &bytes)
    }

    /// Resolve binary [`ThemeMode`] for early startup (`gui.rs`).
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

    /// Update theme from binary [`ThemeMode`], preserving frosted/gradient preset families.
    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        let dark = mode == ThemeMode::Dark;
        self.theme_preset = self.theme_preset.with_polarity(dark);
        self.appearance_mode = mode.appearance_mode();
    }

    /// Select a curated [`ThemePreset`], updating polarity for explicitly light/dark presets while
    /// preserving the current [`AppearanceMode`] for dual-polarity ambient gradient presets.
    pub fn set_theme_preset(&mut self, preset: ThemePreset) {
        self.theme_preset = preset;
        if let Some(mode) = preset.fixed_appearance_mode() {
            self.appearance_mode = mode;
        }
    }

    /// Set appearance mode (`system` | `light` | `dark`) and adapt paired light/dark presets.
    pub fn set_appearance_mode(&mut self, mode: AppearanceMode) {
        self.appearance_mode = mode;
        match mode {
            AppearanceMode::Light => self.theme_preset = self.theme_preset.with_polarity(false),
            AppearanceMode::Dark => self.theme_preset = self.theme_preset.with_polarity(true),
            AppearanceMode::System => {}
        }
    }

    /// Resolve the active [`Palette`] given current OS dark polarity.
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

/// Build the stable preference key for a quota provider (`"{plugin_id}/{provider_id}"` or `provider_id`).
pub fn quota_provider_key(plugin_id: &str, provider_id: &str) -> String {
    let pid = plugin_id.trim();
    let prov = provider_id.trim();
    if pid.is_empty() {
        prov.to_string()
    } else if prov.is_empty() {
        pid.to_string()
    } else {
        format!("{pid}/{prov}")
    }
}

fn dedup_nonempty_keys(list: &mut Vec<String>) {
    let mut seen: Vec<String> = Vec::with_capacity(list.len());
    for raw in list.drain(..) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !seen.iter().any(|s| s.eq_ignore_ascii_case(trimmed)) {
            seen.push(trimmed.to_string());
        }
    }
    *list = seen;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::SettingsSection;

    #[test]
    fn roundtrip_and_corrupt_recovery() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();
        assert!(prefs.close_to_tray);
        assert_eq!(prefs.theme_preset, ThemePreset::GraphiteLight);
        assert_eq!(prefs.accent, AccentPreset::Graphite);
        assert_eq!(prefs.plugin_section, PluginSection::Installed);
        assert_eq!(prefs.installed_plugin_category, PluginCategory::All);
        assert_eq!(prefs.marketplace_plugin_category, PluginCategory::All);
        assert_eq!(prefs.last_scope, "local");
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
        prefs.plugin_section = PluginSection::Marketplace;
        prefs.installed_plugin_category = PluginCategory::Core;
        prefs.marketplace_plugin_category = PluginCategory::Tools;
        prefs.last_scope = "node:home-nas".into();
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
        assert_eq!(loaded.plugin_section, PluginSection::Marketplace);
        assert_eq!(loaded.installed_plugin_category, PluginCategory::Core);
        assert_eq!(loaded.marketplace_plugin_category, PluginCategory::Tools);
        assert_eq!(loaded.last_scope, "node:home-nas");

        // Corrupt JSON -> quarantined backup + safe Graphite default fallback
        std::fs::write(tmp.path().join(DESKTOP_PREFS_FILE), b"{broken").expect("corrupt");
        let (fallback, backup) = DesktopPrefs::load(tmp.path());
        assert!(backup.expect("backup").is_file());
        assert_eq!(fallback.theme_mode(), ThemeMode::Light);
        assert_eq!(fallback.theme_preset, ThemePreset::GraphiteLight);
        assert_eq!(fallback.accent, AccentPreset::Graphite);
        assert!(fallback.close_to_tray);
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
            last_page: "mcp".into(),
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
    fn clamps_default_window_to_small_display() {
        let mut win = WindowPrefs::default();
        win.clamp_to_displays(&[(0.0, 0.0, 1536.0, 824.0)]);
        assert!(win.width <= 1496.0);
        assert!(win.height <= 784.0);
    }

    #[test]
    fn gradient_and_graphite_presets_preserve_system_and_dark_polarity() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();

        // System mode resolves GraphiteLight vs GraphiteDark cleanly
        prefs.set_appearance_mode(AppearanceMode::System);
        assert!(!prefs.resolve_palette(false).is_dark());
        assert!(prefs.resolve_palette(true).is_dark());

        // Explicit dark skins switch polarity to Dark
        prefs.set_theme_preset(ThemePreset::GraphiteDark);
        assert_eq!(prefs.appearance_mode, AppearanceMode::Dark);
        assert!(prefs.resolve_palette(false).is_dark());

        prefs.set_theme_preset(ThemePreset::EspressoDark);
        assert_eq!(prefs.appearance_mode, AppearanceMode::Dark);

        // Switching to a gradient skin while in Dark mode preserves Dark polarity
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

        prefs.set_appearance_mode(AppearanceMode::System);
        prefs.set_theme_preset(ThemePreset::SakuraGlass);
        assert_eq!(prefs.appearance_mode, AppearanceMode::System);
        assert!(prefs.resolve_palette(true).is_dark());
        assert!(!prefs.resolve_palette(false).is_dark());

        prefs.set_theme_preset(ThemePreset::WarmPaper);
        assert_eq!(prefs.appearance_mode, AppearanceMode::Light);
        prefs.set_appearance_mode(AppearanceMode::Dark);
        assert_eq!(prefs.theme_preset, ThemePreset::EspressoDark);

        prefs.set_theme_preset(ThemePreset::SunsetGlass);
        prefs.accent = AccentPreset::Terracotta;
        prefs.save(tmp.path()).expect("save");

        let (loaded, quarantined) = DesktopPrefs::load(tmp.path());
        assert!(quarantined.is_none());
        assert_eq!(loaded.theme_preset, ThemePreset::SunsetGlass);
        assert_eq!(loaded.appearance_mode, AppearanceMode::Dark);
        assert_eq!(loaded.accent, AccentPreset::Terracotta);
    }

    #[test]
    fn quota_provider_order_and_hidden_persist_filter_and_reorder() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();
        let items = vec![
            ("provider-a", "alpha"),
            ("provider-b", "beta"),
            ("provider-c", "gamma"),
        ];
        let keys: Vec<String> = items
            .iter()
            .map(|(pl, pr)| quota_provider_key(pl, pr))
            .collect();

        // Move gamma up twice -> gamma, alpha, beta
        assert!(prefs.move_quota_provider(&keys, "provider-c/gamma", -1));
        let after1: Vec<String> = prefs
            .order_and_filter_quota_items(items.clone(), true, |(pl, pr)| (pl, pr))
            .into_iter()
            .map(|(pl, pr)| quota_provider_key(pl, pr))
            .collect();
        assert_eq!(
            after1,
            vec!["provider-a/alpha", "provider-c/gamma", "provider-b/beta"]
        );
        assert!(prefs.move_quota_provider(&after1, "provider-c/gamma", -1));

        // Hide alpha
        assert!(prefs.toggle_quota_provider_hidden("provider-a", "alpha"));
        assert!(prefs.is_quota_provider_hidden("provider-a", "alpha"));

        // Save and reload from disk
        prefs.save(tmp.path()).expect("save");
        let (mut loaded, quarantined) = DesktopPrefs::load(tmp.path());
        assert!(quarantined.is_none());

        // Newly discovered provider delta stays at end after custom-ordered items; hidden alpha excluded
        let mut expanded = items;
        expanded.push(("provider-d", "delta"));
        let visible: Vec<&str> = loaded
            .order_and_filter_quota_items(expanded.clone(), false, |(pl, pr)| (pl, pr))
            .into_iter()
            .map(|(_, pr)| pr)
            .collect();
        assert_eq!(visible, vec!["gamma", "beta", "delta"]);

        // Include hidden preserves custom order with alpha present
        let all: Vec<&str> = loaded
            .order_and_filter_quota_items(expanded, true, |(pl, pr)| (pl, pr))
            .into_iter()
            .map(|(_, pr)| pr)
            .collect();
        assert_eq!(all, vec!["gamma", "alpha", "beta", "delta"]);

        // Reset restores default order & unhides all
        loaded.reset_quota_provider_prefs();
        assert!(loaded.quota_provider_order.is_empty());
        assert!(loaded.hidden_quota_providers.is_empty());
    }
}
