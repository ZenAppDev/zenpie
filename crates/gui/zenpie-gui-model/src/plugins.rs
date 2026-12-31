mod ops;
mod preview;

pub use preview::*;

use std::collections::{BTreeMap, HashMap};

use crate::client::AdminClient;
use crate::i18n::{HostKey, Locale, current_locale, host_f, host_t, host_text};
use zenpie_api::{
    PluginHostKind, PluginState, PluginSyncRequest, PluginUpdateStatus, RegistryEntryInfo,
    SourceInfo, SourceSyncInfo,
};
use zenpie_x::json::Value;

pub const EXCLUSIVE_SLOTS: [&str; 4] = ["router", "protocol", "mcp", "skills"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PluginHost {
    Gateway,

    Local,
}

impl PluginHost {
    pub fn for_slots(slots: &[String]) -> Self {
        if slots.iter().any(|s| s == "skills" || s == "agent") {
            Self::Local
        } else {
            Self::Gateway
        }
    }

    pub const fn label_for(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::Gateway => HostKey::PluginsHostGateway,
            Self::Local => HostKey::PluginsHostLocal,
        };
        host_text(locale, key)
    }

    pub fn label(self) -> &'static str {
        self.label_for(current_locale())
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub enum PluginCenterError {
    Gateway(String),

    ConfirmMismatch,

    Decode(String),
}

impl std::fmt::Display for PluginCenterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gateway(v0) => {
                f.write_str(&host_f(HostKey::PluginsErrGateway, &[("detail", v0)]))
            }
            Self::ConfirmMismatch => f.write_str(host_t(HostKey::PluginsErrConfirmMismatch)),
            Self::Decode(v0) => f.write_str(&host_f(HostKey::PluginsErrDecode, &[("detail", v0)])),
        }
    }
}

impl std::error::Error for PluginCenterError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPluginRow {
    pub id: String,

    pub name: String,

    pub version: String,

    pub kind: String,

    pub slots: Vec<String>,

    pub host: PluginHost,

    pub source: String,

    pub enabled: bool,

    pub active: bool,

    pub state_label: String,

    pub sha256: Option<String>,

    pub update: Option<PluginUpdateStatus>,

    pub can_rollback: bool,

    pub pinned: bool,

    pub pending_reasons: Vec<String>,

    pub capabilities: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveConfirmModel {
    pub id: String,

    pub name: String,

    pub version: String,

    pub host: PluginHost,

    pub slots: Vec<String>,

    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDetailSnapshot {
    pub id: String,

    pub host: PluginHost,

    pub module: String,

    pub granted_hosts: Vec<String>,

    pub settings: Value,
}

#[derive(Debug, Clone)]
pub enum PluginDrawerRequest {
    ListSources,

    AddSource {
        id: String,

        repository: String,

        index_url: Option<String>,
    },

    RemoveSource {
        id: String,
    },

    PreviewInstallRepo {
        repository: String,
    },

    LoadDetail {
        id: String,

        host: PluginHost,

        module: String,
    },

    SaveDetail {
        id: String,

        host: PluginHost,

        module: String,

        granted_hosts: Option<Vec<String>>,

        settings: Value,
    },
}

#[derive(Debug, Clone)]
pub enum PluginDrawerResponse {
    Sources(Vec<SourceInfo>),

    PreviewReady,

    Detail(PluginDetailSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPluginRow {
    pub source_id: String,

    pub entry: RegistryEntryInfo,

    pub host: PluginHost,

    pub installed: bool,

    pub new_in_registry: bool,

    pub incompatible: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalPluginsSnapshot {
    pub installed: Vec<InstalledPluginRow>,

    pub update_count: usize,

    pub descriptions: BTreeMap<String, String>,

    pub icons: BTreeMap<String, String>,
}

impl LocalPluginsSnapshot {
    pub fn description(&self, id: &str) -> Option<&str> {
        self.descriptions
            .get(id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn resolve_description<'a>(
        &'a self,
        id: &str,
        remote: Option<&'a RemoteCatalogSnapshot>,
    ) -> &'a str {
        if let Some(desc) = self.description(id) {
            return desc;
        }
        remote
            .and_then(|r| r.catalog.iter().find(|item| item.entry.id == id))
            .map(|item| item.entry.description.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("")
    }

    pub fn icon_svg(&self, id: &str) -> Option<&str> {
        self.icons
            .get(id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn resolve_icon_svg<'a>(
        &'a self,
        id: &str,
        remote: Option<&'a RemoteCatalogSnapshot>,
    ) -> Option<&'a str> {
        if let Some(svg) = self.icon_svg(id) {
            return Some(svg);
        }
        remote.and_then(|r| r.icon_svg(id))
    }
}

pub fn resolve_plugin_icon_svg<'a>(
    id: &str,
    local: Option<&'a LocalPluginsSnapshot>,
    remote: Option<&'a RemoteCatalogSnapshot>,
) -> Option<&'a str> {
    if let Some(snap) = local
        && let Some(svg) = snap.icon_svg(id)
    {
        return Some(svg);
    }
    remote.and_then(|r| r.icon_svg(id))
}

pub fn resolve_installed_description<'a>(
    id: &str,
    local: Option<&'a LocalPluginsSnapshot>,
    remote: Option<&'a RemoteCatalogSnapshot>,
) -> &'a str {
    if let Some(snap) = local {
        return snap.resolve_description(id, remote);
    }
    remote
        .and_then(|r| r.catalog.iter().find(|item| item.entry.id == id))
        .map(|item| item.entry.description.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("")
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteCatalogSnapshot {
    pub catalog: Vec<CatalogPluginRow>,

    pub new_count: usize,

    pub last_synced_at: Option<u64>,

    pub stale: bool,

    pub sources: Vec<SourceSyncInfo>,

    pub icons: BTreeMap<String, String>,
}

impl RemoteCatalogSnapshot {
    pub fn icon_svg(&self, id: &str) -> Option<&str> {
        self.icons
            .get(id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone)]
pub struct PluginCenter {
    pub admin: AdminClient,
}

impl PluginCenter {
    pub fn new(admin: AdminClient) -> Self {
        Self { admin }
    }

    fn host_from_api(h: PluginHostKind) -> PluginHost {
        match h {
            PluginHostKind::Local => PluginHost::Local,
            PluginHostKind::Gateway => PluginHost::Gateway,
        }
    }

    pub async fn local_snapshot(&self) -> Result<LocalPluginsSnapshot, PluginCenterError> {
        let (gw_plugins_res, gw_updates_res) =
            tokio::join!(self.admin.plugins(), self.admin.plugin_updates());
        let gw_plugins = gw_plugins_res.map_err(|e| PluginCenterError::Gateway(e.to_string()))?;

        let mut updates: HashMap<String, PluginUpdateStatus> = HashMap::new();
        for st in gw_updates_res.unwrap_or_default() {
            updates.insert(st.id().to_string(), st);
        }

        let mut installed = Vec::new();
        let mut descriptions = BTreeMap::new();
        let mut icons = BTreeMap::new();
        for p in gw_plugins {
            let slots: Vec<String> = p.slots.iter().map(|s| s.slot.clone()).collect();
            let host = Self::host_from_api(p.host);
            let active = matches!(p.state, PluginState::Active { .. });
            let state_label = host_t(match &p.state {
                PluginState::Active { .. } => HostKey::PluginsStateActive,
                PluginState::Inactive => HostKey::PluginsStateInactive,
                PluginState::PendingConfirmation { .. } => HostKey::PluginsStatePending,
                PluginState::Rejected { .. } => HostKey::PluginsStateRejected,
                PluginState::Quarantined => HostKey::PluginsStateQuarantined,
                PluginState::Failed { .. } => HostKey::PluginsStateFailed,
                _ => HostKey::PluginsStateUnknown,
            })
            .into();
            let pending_reasons = match &p.state {
                PluginState::PendingConfirmation { reasons } => reasons.clone(),
                _ => Vec::new(),
            };
            let update = updates.get(&p.id).cloned();
            let can_rollback = p.can_rollback;
            let pinned = p.pinned || matches!(update, Some(PluginUpdateStatus::Pinned { .. }));
            let trimmed_desc = p.description.trim();
            if !trimmed_desc.is_empty() {
                descriptions.insert(p.id.clone(), trimmed_desc.to_string());
            }
            if let Some(svg) = p
                .icon_svg
                .filter(|s| zenpie_x::icon::validate_icon_svg(s).is_ok())
            {
                icons.insert(p.id.clone(), svg);
            }
            installed.push(InstalledPluginRow {
                id: p.id,
                name: p.name,
                version: p.version,
                kind: p.kind,
                slots,
                host,
                source: p.source,
                enabled: p.enabled,
                active,
                state_label,
                sha256: p.sha256,
                update,
                can_rollback,
                pinned,
                pending_reasons,
                capabilities: p.capabilities,
            });
        }
        zenpie_x::sort::sort_by(&mut installed, |a, b| a.id.cmp(&b.id));

        let update_count = installed
            .iter()
            .filter(|p| {
                !p.pinned && matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. }))
            })
            .count();

        Ok(LocalPluginsSnapshot {
            installed,
            update_count,
            descriptions,
            icons,
        })
    }

    pub async fn cached_catalog(
        &self,
        mark_seen: bool,
    ) -> Result<RemoteCatalogSnapshot, PluginCenterError> {
        let (resp_res, icons_res) = tokio::join!(
            self.admin.plugin_catalog(None, mark_seen),
            self.admin.catalog_icons(),
        );
        let resp = resp_res.map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        let catalog: Vec<CatalogPluginRow> = resp
            .plugins
            .into_iter()
            .map(|d| {
                let slot_names: Vec<String> =
                    d.entry.slots.iter().map(|s| s.slot.clone()).collect();
                let host = PluginHost::for_slots(&slot_names);
                CatalogPluginRow {
                    source_id: d.source_id,
                    entry: d.entry,
                    host,
                    installed: d.installed,
                    new_in_registry: d.new_in_registry,
                    incompatible: d.incompatible,
                }
            })
            .collect();
        let new_count = catalog.iter().filter(|c| c.new_in_registry).count();
        let icons = icons_res.map(|r| r.icons).unwrap_or_default();
        Ok(RemoteCatalogSnapshot {
            catalog,
            new_count,
            last_synced_at: resp.last_synced_at,
            stale: resp.stale,
            sources: resp.sources,
            icons,
        })
    }

    pub async fn sync_catalog(
        &self,
        source: Option<&str>,
        force: bool,
        mark_seen: bool,
    ) -> Result<RemoteCatalogSnapshot, PluginCenterError> {
        let req = PluginSyncRequest {
            source: source.map(str::to_string),
            force,
            mark_seen: false,
        };
        self.admin
            .sync_plugins(&req)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        self.cached_catalog(mark_seen).await
    }
}
