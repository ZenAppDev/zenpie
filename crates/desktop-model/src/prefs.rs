use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use deser::{Deserialize, Serialize};

use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{
    AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset, clamp_text_scale, size,
};

pub const DESKTOP_PREFS_FILE: &str = "desktop.json";

pub const CURRENT_PREFS_SCHEMA: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowPrefs {
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub x: Option<f32>,

    #[deser(default, skip_serializing_if = Option::is_none)]
    pub y: Option<f32>,

    #[deser(default = default_width())]
    pub width: f32,

    #[deser(default = default_height())]
    pub height: f32,

    #[deser(default)]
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
    #[deser(default = legacy_schema())]
    pub schema_version: u32,

    #[deser(default)]
    pub theme_preset: ThemePreset,

    #[deser(default)]
    pub appearance_mode: AppearanceMode,

    #[deser(default = default_text_scale())]
    pub text_scale: f32,

    #[deser(default = default_close_to_tray())]
    pub close_to_tray: bool,

    #[deser(default)]
    pub reduce_motion: bool,

    #[deser(default)]
    pub hide_accounts: bool,

    #[deser(default)]
    pub oobe_completed: bool,

    #[deser(default)]
    pub window: WindowPrefs,

    #[deser(default)]
    pub sidebar_collapsed: bool,

    #[deser(default = default_page())]
    pub last_page: String,

    #[deser(default)]
    pub plugin_section: PluginSection,

    #[deser(default)]
    pub installed_plugin_category: PluginCategory,

    #[deser(default)]
    pub marketplace_plugin_category: PluginCategory,

    #[deser(default = default_scope())]
    pub last_scope: String,

    #[deser(default)]
    pub selections: BTreeMap<String, String>,

    #[deser(default)]
    pub filters: BTreeMap<String, usize>,

    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub quota_provider_order: Vec<String>,

    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub hidden_quota_providers: Vec<String>,
}

fn legacy_schema() -> u32 {
    1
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
        }
    }
}

impl DesktopPrefs {
    pub fn load(config_dir: &Path) -> (Self, Option<PathBuf>) {
        let path = config_dir.join(DESKTOP_PREFS_FILE);
        let (mut prefs, quarantined) = zenpie_x::load_json_or_quarantine::<Self>(&path);
        prefs.normalize();
        (prefs, quarantined)
    }

    pub fn normalize(&mut self) {
        if self.schema_version < CURRENT_PREFS_SCHEMA {
            self.theme_preset = ThemePreset::GoogleBlue;
        }
        self.schema_version = CURRENT_PREFS_SCHEMA;
        self.text_scale = clamp_text_scale(self.text_scale);
        if self.last_scope.trim().is_empty() || self.last_scope == "federation_all" {
            self.last_scope = default_scope();
        }
        dedup_nonempty_keys(&mut self.quota_provider_order);
        dedup_nonempty_keys(&mut self.hidden_quota_providers);
    }

    fn is_local_node(node_id: Option<&str>) -> bool {
        node_id.is_none_or(|s| s.trim().is_empty())
    }

    pub fn is_quota_provider_hidden_scoped(
        &self,
        node_id: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
    ) -> bool {
        let full = scoped_quota_provider_key(node_id, plugin_id, provider_id);
        let bare = Self::is_local_node(node_id)
            .then(|| provider_id.trim())
            .filter(|s| !s.is_empty());
        self.hidden_quota_providers.iter().any(|k| {
            k.eq_ignore_ascii_case(&full) || bare.is_some_and(|b| k.eq_ignore_ascii_case(b))
        })
    }

    pub fn is_quota_provider_hidden(&self, plugin_id: &str, provider_id: &str) -> bool {
        self.is_quota_provider_hidden_scoped(None, plugin_id, provider_id)
    }

    pub fn toggle_quota_provider_hidden_scoped(
        &mut self,
        node_id: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
    ) -> bool {
        let full = scoped_quota_provider_key(node_id, plugin_id, provider_id);
        let bare = Self::is_local_node(node_id)
            .then(|| provider_id.trim())
            .filter(|s| !s.is_empty());
        if self.is_quota_provider_hidden_scoped(node_id, plugin_id, provider_id) {
            self.hidden_quota_providers.retain(|k| {
                !k.eq_ignore_ascii_case(&full) && bare.is_none_or(|b| !k.eq_ignore_ascii_case(b))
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

    pub fn toggle_quota_provider_hidden(&mut self, plugin_id: &str, provider_id: &str) -> bool {
        self.toggle_quota_provider_hidden_scoped(None, plugin_id, provider_id)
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
        indexed.sort_by_key(|(rank, orig_idx, _)| (*rank, *orig_idx));
        indexed.into_iter().map(|(_, _, item)| item).collect()
    }

    pub fn order_and_filter_quota_items<T>(
        &self,
        items: Vec<T>,
        include_hidden: bool,
        key_of: fn(&T) -> (&str, &str),
    ) -> Vec<T> {
        let mut indexed: Vec<(usize, usize, T)> = items
            .into_iter()
            .enumerate()
            .filter_map(|(orig_idx, item)| {
                let (plugin_id, provider_id) = key_of(&item);
                let rank =
                    self.quota_item_rank_scoped(include_hidden, None, plugin_id, provider_id)?;
                Some((rank, orig_idx, item))
            })
            .collect();
        indexed.sort_by_key(|(rank, orig_idx, _)| (*rank, *orig_idx));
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
        let bare = Self::is_local_node(node_id)
            .then(|| provider_id.trim())
            .filter(|s| !s.is_empty());
        self.quota_provider_order.iter().position(|k| {
            k.eq_ignore_ascii_case(&full) || bare.is_some_and(|b| k.eq_ignore_ascii_case(b))
        })
    }

    pub fn save(&self, config_dir: &Path) -> std::io::Result<()> {
        let mut copy = self.clone();
        copy.schema_version = CURRENT_PREFS_SCHEMA;
        copy.text_scale = clamp_text_scale(copy.text_scale);
        let bytes = zenpie_x::json::to_vec_pretty(&copy)
            .map_err(|e| std::io::Error::other(format!("序列化 desktop.json 失败：{e}")))?;
        zenpie_x::atomic_write(&config_dir.join(DESKTOP_PREFS_FILE), &bytes)
    }

    pub fn theme_mode(&self) -> ThemeMode {
        match self.appearance_mode {
            AppearanceMode::Dark => ThemeMode::Dark,
            AppearanceMode::Light | AppearanceMode::System => ThemeMode::Light,
        }
    }

    pub fn set_theme_preset(&mut self, preset: ThemePreset) {
        self.theme_preset = preset;
    }

    pub fn set_appearance_mode(&mut self, mode: AppearanceMode) {
        self.appearance_mode = mode;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_quota_provider_key_formats_local_and_remote() {
        assert_eq!(
            scoped_quota_provider_key(None, "provider-openai", "openai"),
            "provider-openai/openai"
        );
        assert_eq!(
            scoped_quota_provider_key(Some("   "), "provider-openai", "openai"),
            "provider-openai/openai"
        );
        assert_eq!(
            scoped_quota_provider_key(Some("hk"), "provider-openai", "openai"),
            "peer:hk/provider-openai/openai"
        );
        assert_eq!(
            scoped_quota_provider_key(Some(" hk "), "provider-openai", "openai"),
            "peer:hk/provider-openai/openai"
        );
    }

    #[test]
    fn scoped_hidden_isolates_local_and_remote_and_legacy_bare_keys() {
        let mut prefs = DesktopPrefs::default();
        // Legacy bare key hides local provider, but NEVER hides remote nodes.
        prefs.hidden_quota_providers.push("openai".into());
        assert!(prefs.is_quota_provider_hidden("provider-openai", "openai"));
        assert!(prefs.is_quota_provider_hidden_scoped(None, "provider-openai", "openai"));
        assert!(prefs.is_quota_provider_hidden_scoped(Some("  "), "provider-openai", "openai"));
        assert!(!prefs.is_quota_provider_hidden_scoped(Some("hk"), "provider-openai", "openai"));

        // Toggling local removes legacy bare key; toggling remote stores peer-scoped key.
        assert!(!prefs.toggle_quota_provider_hidden("provider-openai", "openai"));
        assert!(prefs.hidden_quota_providers.is_empty());

        assert!(prefs.toggle_quota_provider_hidden_scoped(Some("hk"), "provider-openai", "openai"));
        assert_eq!(
            prefs.hidden_quota_providers,
            vec!["peer:hk/provider-openai/openai"]
        );
        assert!(prefs.is_quota_provider_hidden_scoped(Some("hk"), "provider-openai", "openai"));
        assert!(!prefs.is_quota_provider_hidden_scoped(Some("us"), "provider-openai", "openai"));
        assert!(!prefs.is_quota_provider_hidden("provider-openai", "openai"));

        // Toggling remote back off clears only remote key.
        assert!(prefs.toggle_quota_provider_hidden("provider-openai", "openai"));
        assert!(!prefs.toggle_quota_provider_hidden_scoped(
            Some("hk"),
            "provider-openai",
            "openai"
        ));
        assert!(prefs.is_quota_provider_hidden("provider-openai", "openai"));
        assert!(!prefs.is_quota_provider_hidden_scoped(Some("hk"), "provider-openai", "openai"));
    }

    #[test]
    fn scoped_order_and_filter_handles_cross_node_ordering_and_legacy_bare_order() {
        let prefs = DesktopPrefs {
            quota_provider_order: vec![
                "peer:hk/provider-openai/openai".into(),
                "openai".into(), // legacy bare entry applies only to local
                "peer:us/provider-openai/openai".into(),
            ],
            hidden_quota_providers: vec!["openai".into()],
            ..Default::default()
        };

        #[derive(Debug, PartialEq, Eq)]
        struct Item {
            node: Option<&'static str>,
            plugin: &'static str,
            provider: &'static str,
        }

        let items = vec![
            Item {
                node: Some("us"),
                plugin: "provider-openai",
                provider: "openai",
            },
            Item {
                node: None,
                plugin: "provider-anthropic",
                provider: "anthropic",
            },
            Item {
                node: None,
                plugin: "provider-openai",
                provider: "openai",
            },
            Item {
                node: Some("hk"),
                plugin: "provider-openai",
                provider: "openai",
            },
        ];

        // With include_hidden = true: order should be hk/openai, local/openai, us/openai, local/anthropic.
        let ordered_all =
            prefs.order_and_filter_quota_items_scoped(items, true, |i| (i.node, i.plugin, i.provider));
        assert_eq!(
            ordered_all
                .iter()
                .map(|i| (i.node, i.provider))
                .collect::<Vec<_>>(),
            vec![
                (Some("hk"), "openai"),
                (None, "openai"),
                (Some("us"), "openai"),
                (None, "anthropic"),
            ]
        );

        // With include_hidden = false: only local openai is hidden; hk/openai and us/openai remain!
        let ordered_visible = prefs.order_and_filter_quota_items_scoped(
            ordered_all,
            false,
            |i| (i.node, i.plugin, i.provider),
        );
        assert_eq!(
            ordered_visible
                .iter()
                .map(|i| (i.node, i.provider))
                .collect::<Vec<_>>(),
            vec![
                (Some("hk"), "openai"),
                (Some("us"), "openai"),
                (None, "anthropic"),
            ]
        );
    }
}
