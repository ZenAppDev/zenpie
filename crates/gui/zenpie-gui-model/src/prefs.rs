use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::{HostKey, LocalePreference, host_f};
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::Palette;
use crate::tokens::{
    AppearanceMode, DEFAULT_TEXT_SCALE, ThemeMode, ThemePreset, clamp_text_scale, size,
};

pub const DESKTOP_PREFS_FILE: &str = "desktop.json";

pub const CURRENT_PREFS_SCHEMA: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,

    #[serde(default = "default_width")]
    pub width: f32,

    #[serde(default = "default_height")]
    pub height: f32,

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopPrefs {
    #[serde(default = "default_schema")]
    pub schema_version: u32,

    #[serde(default)]
    pub theme_preset: ThemePreset,

    #[serde(default)]
    pub appearance_mode: AppearanceMode,

    #[serde(default)]
    pub locale: LocalePreference,

    #[serde(default = "default_text_scale")]
    pub text_scale: f32,

    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,

    #[serde(default)]
    pub reduce_motion: bool,

    #[serde(default)]
    pub hide_accounts: bool,

    #[serde(default)]
    pub oobe_completed: bool,

    #[serde(default)]
    pub window: WindowPrefs,

    #[serde(default)]
    pub sidebar_collapsed: bool,

    #[serde(default = "default_page")]
    pub last_page: String,

    #[serde(default)]
    pub plugin_section: PluginSection,

    #[serde(default)]
    pub installed_plugin_category: PluginCategory,

    #[serde(default)]
    pub marketplace_plugin_category: PluginCategory,

    #[serde(default = "default_scope")]
    pub last_scope: String,

    #[serde(default)]
    pub selections: BTreeMap<String, String>,

    #[serde(default)]
    pub filters: BTreeMap<String, usize>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_provider_order: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_quota_providers: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub favorite_models: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_agents: Vec<String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, zenpie_x::json::Value>,
}

fn default_schema() -> u32 {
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
            theme_preset: ThemePreset::GoogleBlue,
            appearance_mode: AppearanceMode::Light,
            locale: LocalePreference::System,
            text_scale: DEFAULT_TEXT_SCALE,
            close_to_tray: true,
            reduce_motion: false,
            hide_accounts: false,
            oobe_completed: false,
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
            favorite_models: Vec::new(),
            hidden_agents: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

impl DesktopPrefs {
    pub fn load(config_dir: &Path) -> (Self, Option<PathBuf>) {
        let path = config_dir.join(DESKTOP_PREFS_FILE);
        let (mut prefs, quarantined) = zenpie_x::load_json_or_quarantine::<Self>(&path);
        // Migrate legacy v0.4 `#[serde(flatten)]` top-level `kits` into `extra["kits"]`.
        if !prefs.extra.contains_key("kits")
            && let Ok(raw) = std::fs::read(&path)
            && let Ok(val) = zenpie_x::json::from_slice::<zenpie_x::json::Value>(&raw)
            && let Some(kits) = val.get("kits")
        {
            prefs.extra.insert("kits".to_string(), kits.clone());
        }
        prefs.normalize();
        (prefs, quarantined)
    }

    pub fn normalize(&mut self) {
        self.schema_version = CURRENT_PREFS_SCHEMA;
        self.text_scale = clamp_text_scale(self.text_scale);
        if self.last_scope.trim().is_empty() {
            self.last_scope = default_scope();
        }
        dedup_nonempty_keys(&mut self.quota_provider_order);
        dedup_nonempty_keys(&mut self.hidden_quota_providers);
        dedup_nonempty_keys(&mut self.hidden_agents);
    }

    pub fn is_quota_provider_hidden_scoped(
        &self,
        node_id: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
    ) -> bool {
        let full = scoped_quota_provider_key(node_id, plugin_id, provider_id);
        self.hidden_quota_providers
            .iter()
            .any(|k| k.eq_ignore_ascii_case(&full))
    }

    pub fn toggle_quota_provider_hidden_scoped(
        &mut self,
        node_id: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
    ) -> bool {
        let full = scoped_quota_provider_key(node_id, plugin_id, provider_id);
        if self.is_quota_provider_hidden_scoped(node_id, plugin_id, provider_id) {
            self.hidden_quota_providers
                .retain(|k| !k.eq_ignore_ascii_case(&full));
            false
        } else {
            if !full.is_empty() {
                self.hidden_quota_providers.push(full);
            }
            dedup_nonempty_keys(&mut self.hidden_quota_providers);
            true
        }
    }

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

        for existing in &self.quota_provider_order {
            if !next.iter().any(|k| k.eq_ignore_ascii_case(existing)) {
                next.push(existing.clone());
            }
        }
        dedup_nonempty_keys(&mut next);
        self.quota_provider_order = next;
        true
    }

    pub fn reset_quota_provider_prefs(&mut self) {
        self.quota_provider_order.clear();
        self.hidden_quota_providers.clear();
    }

    pub fn order_and_filter_quota_items_scoped<T>(
        &self,
        items: Vec<T>,
        include_hidden: bool,
        key_of: fn(&T) -> (Option<&str>, &str, &str),
    ) -> Vec<T> {
        let mut indexed: Vec<(usize, usize, T)> = items
            .into_iter()
            .enumerate()
            .filter_map(|(orig_idx, item)| {
                let (node_id, plugin_id, provider_id) = key_of(&item);
                let rank =
                    self.quota_item_rank_scoped(include_hidden, node_id, plugin_id, provider_id)?;
                Some((rank, orig_idx, item))
            })
            .collect();
        zenpie_x::sort::sort_by_key(&mut indexed, |(rank, orig_idx, _)| (*rank, *orig_idx));
        indexed.into_iter().map(|(_, _, item)| item).collect()
    }

    #[inline(never)]
    fn quota_item_rank_scoped(
        &self,
        include_hidden: bool,
        node_id: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
    ) -> Option<usize> {
        if !include_hidden && self.is_quota_provider_hidden_scoped(node_id, plugin_id, provider_id)
        {
            return None;
        }
        Some(
            self.quota_order_index_scoped(node_id, plugin_id, provider_id)
                .unwrap_or(usize::MAX),
        )
    }

    fn quota_order_index_scoped(
        &self,
        node_id: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
    ) -> Option<usize> {
        let full = scoped_quota_provider_key(node_id, plugin_id, provider_id);
        self.quota_provider_order
            .iter()
            .position(|k| k.eq_ignore_ascii_case(&full))
    }

    pub fn save(&self, config_dir: &Path) -> std::io::Result<()> {
        let mut copy = self.clone();
        copy.schema_version = CURRENT_PREFS_SCHEMA;
        copy.text_scale = clamp_text_scale(copy.text_scale);
        let bytes = zenpie_x::json::to_vec_pretty(&copy).map_err(|e| {
            let detail = e.to_string();
            std::io::Error::other(host_f(
                HostKey::PrefsSerializeFailed,
                &[("detail", &detail)],
            ))
        })?;
        zenpie_x::atomic_write(&config_dir.join(DESKTOP_PREFS_FILE), &bytes)
    }

    pub fn theme_mode(&self) -> ThemeMode {
        match self.appearance_mode {
            AppearanceMode::Dark => ThemeMode::Dark,
            AppearanceMode::Light | AppearanceMode::System => ThemeMode::Light,
        }
    }

    pub fn resolve_palette(&self, system_is_dark: bool) -> Palette {
        let dark = self.appearance_mode.resolve_dark(system_is_dark);
        Palette::resolve(self.theme_preset, dark)
    }

    pub fn set_last_page(&mut self, page: &PageId) {
        self.last_page = format_page_id(page);
    }
}

pub fn format_page_id(page: &PageId) -> String {
    page.as_key()
}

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

pub fn scoped_quota_provider_key(
    node_id: Option<&str>,
    plugin_id: &str,
    provider_id: &str,
) -> String {
    let base = quota_provider_key(plugin_id, provider_id);
    match node_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(nid) => format!("peer:{nid}/{base}"),
        None => base,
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
