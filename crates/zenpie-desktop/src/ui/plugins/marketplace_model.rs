//! 插件市场纯数据关联、筛选、确定性排序与 `deprecated` 折叠模型（无渲染框架依赖）。

use serde_json::Value;
use zenpie_api::PluginUpdateStatus;

use crate::plugins::{CatalogPluginRow, LocalPluginsSnapshot, RemoteCatalogSnapshot};
use crate::shell::PluginCategory;

/// 市场卡片与本机已安装状态实时交叉核对后的动作状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MarketplaceInstallState {
    /// 本机尚未安装且与当前客户端兼容。
    NotInstalled,
    /// 本机已安装且发现可升级新版本（未锁定）。
    UpdateAvailable {
        installed_version: String,
        latest_version: String,
    },
    /// 本机已安装且已是当前可用版本（或已锁定版本）。
    InstalledUpToDate { installed_version: String },
    /// 与当前客户端或平台不兼容。
    Incompatible(String),
}

impl MarketplaceInstallState {
    pub(super) fn is_installed(&self) -> bool {
        matches!(
            self,
            Self::UpdateAvailable { .. } | Self::InstalledUpToDate { .. }
        )
    }
}

/// 判定 `RegistryEntryInfo.deprecated`（`Option<Value>`）是否声明已弃用。
pub(super) fn is_entry_deprecated(deprecated: &Option<Value>) -> bool {
    !matches!(
        deprecated,
        None | Some(Value::Null) | Some(Value::Bool(false))
    )
}

fn version_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let clean = raw.trim().trim_start_matches('v');
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

fn version_is_newer(installed: &str, catalog_ver: &str) -> bool {
    match (version_tuple(installed), version_tuple(catalog_ver)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// 实时将市场条目与 `LocalPluginsSnapshot` 按 `entry.id` 关联（修复 `item.installed` 缓存陈旧不同步问题）。
pub(super) fn resolve_marketplace_install_state(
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

pub(super) fn catalog_slot_names(item: &CatalogPluginRow) -> Vec<String> {
    let raw: Vec<String> = item.entry.slots.iter().map(|s| s.slot.clone()).collect();
    if PluginCategory::plugin_slot_label(&item.entry.id, &raw) == "模型目录" {
        vec!["catalog".to_string()]
    } else {
        raw
    }
}

pub(super) fn catalog_matches_search(item: &CatalogPluginRow, query: &str) -> bool {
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

pub(super) fn catalog_item_passes_base_filters(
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

pub(super) fn marketplace_category_count(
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

/// 将符合筛选的市场条目拆分为「常规推荐条目」与「已弃用折叠条目」，并执行确定性排序。
pub(super) fn partition_and_sort_marketplace<'a>(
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use zenpie_api::{RegistryEntryInfo, RegistrySlot};

    use super::*;
    use crate::plugins::{InstalledPluginRow, PluginHost};

    fn catalog_entry(
        id: &str,
        name: &str,
        slot: &str,
        ver: &str,
        cached_installed: bool,
        new_in_registry: bool,
        deprecated: Option<Value>,
    ) -> CatalogPluginRow {
        CatalogPluginRow {
            source_id: "official".into(),
            entry: RegistryEntryInfo {
                id: id.into(),
                name: name.into(),
                description: format!("{name} 功能简介"),
                path: format!("plugins/{id}"),
                version: ver.into(),
                tag: format!("{id}-v{ver}"),
                abi_version: "1.0".into(),
                min_host_version: None,
                kind: "wasm".into(),
                targets: vec!["*".into()],
                slots: vec![RegistrySlot {
                    slot: slot.into(),
                    cardinality: "multi".into(),
                }],
                download_url: format!("https://example.com/{id}.zenpie-plugin"),
                sha256: "0".repeat(64),
                published_at: "2026-12-10T00:00:00Z".into(),
                summary: None,
                changelog_url: None,
                deprecated,
                ..RegistryEntryInfo::default()
            },
            host: PluginHost::for_slots(&[slot.to_string()]),
            installed: cached_installed,
            new_in_registry,
            incompatible: None,
        }
    }

    fn local_row(
        id: &str,
        slot: &str,
        ver: &str,
        pinned: bool,
        update: Option<PluginUpdateStatus>,
    ) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: ver.into(),
            kind: "wasm".into(),
            slots: vec![slot.into()],
            host: PluginHost::for_slots(&[slot.to_string()]),
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "已激活".into(),
            sha256: None,
            update,
            can_rollback: false,
            pinned,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    #[test]
    fn marketplace_live_cross_ref_overrides_stale_cached_installed_and_detects_updates() {
        let stale_removed = catalog_entry(
            "agent-codex",
            "Codex CLI",
            "agent",
            "1.0.0",
            true,
            false,
            None,
        );
        let empty_local = LocalPluginsSnapshot::default();
        assert_eq!(
            resolve_marketplace_install_state(&stale_removed, Some(&empty_local)),
            MarketplaceInstallState::NotInstalled
        );

        let stale_installed = catalog_entry(
            "provider-glm",
            "智谱 GLM",
            "provider",
            "1.2.0",
            false,
            false,
            None,
        );
        let local_with_older = LocalPluginsSnapshot {
            installed: vec![local_row("provider-glm", "provider", "1.1.0", false, None)],
            exclusive_slots: Vec::new(),
            update_count: 1,
            diagnostics: BTreeMap::new(),
            descriptions: BTreeMap::new(),
            icons: BTreeMap::new(),
        };
        assert_eq!(
            resolve_marketplace_install_state(&stale_installed, Some(&local_with_older)),
            MarketplaceInstallState::UpdateAvailable {
                installed_version: "1.1.0".into(),
                latest_version: "1.2.0".into(),
            }
        );

        let local_pinned = LocalPluginsSnapshot {
            installed: vec![local_row("provider-glm", "provider", "1.1.0", true, None)],
            ..LocalPluginsSnapshot::default()
        };
        assert_eq!(
            resolve_marketplace_install_state(&stale_installed, Some(&local_pinned)),
            MarketplaceInstallState::InstalledUpToDate {
                installed_version: "1.1.0".into(),
            }
        );
    }

    #[test]
    fn marketplace_sorts_new_first_folds_deprecated_and_filters_accurately() {
        assert!(!is_entry_deprecated(&None));
        assert!(!is_entry_deprecated(&Some(Value::Bool(false))));
        assert!(is_entry_deprecated(&Some(Value::Bool(true))));
        assert!(is_entry_deprecated(&Some(
            json!({"replacement": "protocol-bridge"})
        )));

        let remote = RemoteCatalogSnapshot {
            catalog: vec![
                catalog_entry(
                    "provider-z",
                    "Zeta",
                    "provider",
                    "1.0.0",
                    false,
                    false,
                    None,
                ),
                catalog_entry(
                    "protocol-hub",
                    "Legacy Protocol Hub",
                    "protocol",
                    "0.9.0",
                    false,
                    false,
                    Some(json!({"reason": "replaced by protocol-bridge"})),
                ),
                catalog_entry(
                    "provider-a",
                    "Alpha",
                    "provider",
                    "1.0.0",
                    false,
                    true,
                    None,
                ),
                catalog_entry("mcp-hub", "MCP 工具", "mcp", "1.0.0", true, false, None),
            ],
            new_count: 1,
            last_synced_at: Some(1_700_000_000),
            stale: false,
            sources: Vec::new(),
            icons: BTreeMap::new(),
        };
        let local = LocalPluginsSnapshot {
            installed: vec![local_row("mcp-hub", "mcp", "1.0.0", false, None)],
            ..LocalPluginsSnapshot::default()
        };

        let (active, deprecated) = partition_and_sort_marketplace(
            &remote,
            Some(&local),
            PluginCategory::All,
            None,
            false,
            "",
        );
        let active_ids: Vec<&str> = active.iter().map(|c| c.entry.id.as_str()).collect();
        assert_eq!(
            active_ids[0], "provider-a",
            "new_in_registry must sort first"
        );
        assert_eq!(active.len(), 3);
        assert_eq!(deprecated.len(), 1);
        assert_eq!(deprecated[0].entry.id, "protocol-hub");

        assert_eq!(
            marketplace_category_count(
                Some(&remote),
                Some(&local),
                PluginCategory::Core,
                None,
                false,
                ""
            ),
            2
        );
        assert_eq!(
            marketplace_category_count(
                Some(&remote),
                Some(&local),
                PluginCategory::Core,
                None,
                true,
                ""
            ),
            1
        );
        assert_eq!(
            marketplace_category_count(
                Some(&remote),
                Some(&local),
                PluginCategory::Tools,
                None,
                false,
                ""
            ),
            0
        );

        // `tools-model-catalog` (declaring `tools` in registry) partitions into `Core` (`模型目录`), not `Tools`.
        let remote_with_catalog = RemoteCatalogSnapshot {
            catalog: vec![
                catalog_entry(
                    "tools-model-catalog",
                    "模型目录",
                    "tools",
                    "0.0.5",
                    false,
                    false,
                    None,
                ),
                catalog_entry(
                    "tools-git-sync",
                    "Git 同步",
                    "tools",
                    "0.0.2",
                    false,
                    false,
                    None,
                ),
            ],
            ..RemoteCatalogSnapshot::default()
        };
        assert_eq!(
            catalog_slot_names(&remote_with_catalog.catalog[0]),
            vec!["catalog".to_string()]
        );
        assert_eq!(
            marketplace_category_count(
                Some(&remote_with_catalog),
                None,
                PluginCategory::Core,
                None,
                false,
                ""
            ),
            1
        );
        assert_eq!(
            marketplace_category_count(
                Some(&remote_with_catalog),
                None,
                PluginCategory::Tools,
                None,
                false,
                ""
            ),
            1
        );
        let (core_active, _) = partition_and_sort_marketplace(
            &remote_with_catalog,
            None,
            PluginCategory::Core,
            None,
            false,
            "",
        );
        assert_eq!(core_active.len(), 1);
        assert_eq!(core_active[0].entry.id, "tools-model-catalog");
    }
}
