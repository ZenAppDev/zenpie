use zenpie_api::PluginUpdateStatus;
use zenpie_x::json::Value;

use crate::plugins::{CatalogPluginRow, LocalPluginsSnapshot, RemoteCatalogSnapshot};
use crate::shell::PluginCategory;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketplaceInstallState {
    NotInstalled,
    UpdateAvailable {
        installed_version: String,
        latest_version: String,
    },
    InstalledUpToDate {
        installed_version: String,
    },
    Incompatible(String),
}

impl MarketplaceInstallState {
    pub fn is_installed(&self) -> bool {
        matches!(
            self,
            Self::UpdateAvailable { .. } | Self::InstalledUpToDate { .. }
        )
    }
}

pub fn is_entry_deprecated(deprecated: &Option<Value>) -> bool {
    !matches!(
        deprecated,
        None | Some(Value::Null) | Some(Value::Bool(false))
    )
}

pub fn version_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let clean = raw.trim().trim_start_matches('v');
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn version_is_newer(installed: &str, catalog_ver: &str) -> bool {
    match (version_tuple(installed), version_tuple(catalog_ver)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn resolve_marketplace_install_state(
    item: &CatalogPluginRow,
    local: Option<&LocalPluginsSnapshot>,
) -> MarketplaceInstallState {
    if let Some(snap) = local {
        if let Some(row) = snap.installed.iter().find(|r| r.id == item.entry.id) {
            if !row.pinned {
                if let Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) = &row.update {
                    return MarketplaceInstallState::UpdateAvailable {
                        installed_version: row.version.clone(),
                        latest_version: latest.clone(),
                    };
                }
                if item.incompatible.is_none()
                    && version_is_newer(&row.version, &item.entry.version)
                {
                    return MarketplaceInstallState::UpdateAvailable {
                        installed_version: row.version.clone(),
                        latest_version: item.entry.version.clone(),
                    };
                }
            }
            return MarketplaceInstallState::InstalledUpToDate {
                installed_version: row.version.clone(),
            };
        }
        if let Some(reason) = &item.incompatible {
            return MarketplaceInstallState::Incompatible(reason.clone());
        }
        return MarketplaceInstallState::NotInstalled;
    }

    if item.installed {
        MarketplaceInstallState::InstalledUpToDate {
            installed_version: item.entry.version.clone(),
        }
    } else if let Some(reason) = &item.incompatible {
        MarketplaceInstallState::Incompatible(reason.clone())
    } else {
        MarketplaceInstallState::NotInstalled
    }
}

pub fn catalog_slot_names(item: &CatalogPluginRow) -> Vec<String> {
    let raw: Vec<String> = item.entry.slots.iter().map(|s| s.slot.clone()).collect();
    if PluginCategory::plugin_slot_label(&item.entry.id, &raw) == "模型目录" {
        vec!["catalog".to_string()]
    } else {
        raw
    }
}

pub fn catalog_matches_search(item: &CatalogPluginRow, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let slots = catalog_slot_names(item);
    let slot_lbl = PluginCategory::plugin_slot_label(&item.entry.id, &slots).to_lowercase();
    item.entry.id.to_lowercase().contains(&q)
        || item.entry.name.to_lowercase().contains(&q)
        || item.entry.description.to_lowercase().contains(&q)
        || slot_lbl.contains(&q)
        || item.source_id.to_lowercase().contains(&q)
}

pub fn catalog_item_passes_base_filters(
    item: &CatalogPluginRow,
    local: Option<&LocalPluginsSnapshot>,
    source_filter: Option<&str>,
    hide_installed: bool,
    query: &str,
) -> bool {
    if let Some(src) = source_filter
        && item.source_id != src
    {
        return false;
    }
    if hide_installed && resolve_marketplace_install_state(item, local).is_installed() {
        return false;
    }
    catalog_matches_search(item, query)
}

pub fn marketplace_category_count(
    remote: Option<&RemoteCatalogSnapshot>,
    local: Option<&LocalPluginsSnapshot>,
    category: PluginCategory,
    source_filter: Option<&str>,
    hide_installed: bool,
    query: &str,
) -> usize {
    let Some(remote) = remote else {
        return 0;
    };
    remote
        .catalog
        .iter()
        .filter(|item| {
            let slots = catalog_slot_names(item);
            category.matches_plugin(&item.entry.id, &slots)
                && catalog_item_passes_base_filters(
                    item,
                    local,
                    source_filter,
                    hide_installed,
                    query,
                )
        })
        .count()
}

pub fn partition_and_sort_marketplace<'a>(
    remote: &'a RemoteCatalogSnapshot,
    local: Option<&LocalPluginsSnapshot>,
    category: PluginCategory,
    source_filter: Option<&str>,
    hide_installed: bool,
    query: &str,
) -> (Vec<&'a CatalogPluginRow>, Vec<&'a CatalogPluginRow>) {
    let mut active = Vec::new();
    let mut deprecated = Vec::new();

    for item in &remote.catalog {
        let slots = catalog_slot_names(item);
        if !category.matches_plugin(&item.entry.id, &slots) {
            continue;
        }
        if !catalog_item_passes_base_filters(item, local, source_filter, hide_installed, query) {
            continue;
        }
        if is_entry_deprecated(&item.entry.deprecated) {
            deprecated.push(item);
        } else {
            active.push(item);
        }
    }

    let key_name = |c: &&CatalogPluginRow| {
        let trimmed = c.entry.name.trim();
        if trimmed.is_empty() {
            c.entry.id.to_lowercase()
        } else {
            trimmed.to_lowercase()
        }
    };

    active.sort_by(|a, b| {
        b.new_in_registry
            .cmp(&a.new_in_registry)
            .then_with(|| key_name(a).cmp(&key_name(b)))
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });
    deprecated.sort_by(|a, b| {
        key_name(a)
            .cmp(&key_name(b))
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });

    (active, deprecated)
}
