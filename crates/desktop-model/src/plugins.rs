pub mod icons;
mod ops;
mod preview;

pub use preview::*;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::client::AdminClient;
use serde_json::Value;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    PluginState, PluginSyncRequest, PluginUpdateStatus, RegistryEntryInfo, SourceInfo,
    SourceSyncInfo,
};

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

    pub fn label(self) -> &'static str {
        match self {
            Self::Gateway => "后台服务",
            Self::Local => "本机",
        }
    }
}

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PluginCenterError {
    #[error("后台服务请求失败：{0}")]
    Gateway(String),

    #[error("本机插件环境异常：{0}")]
    Local(String),

    #[error("本机插件环境未就绪")]
    LocalUnavailable,

    #[error("安装包校验摘要已变化，请重新打开确认框核对")]
    ConfirmMismatch,

    #[error("数据解析失败：{0}")]
    Decode(String),
}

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

#[derive(Debug)]
pub enum PluginDispatchedEvent {
    DrawerAction {
        request: PluginDrawerRequest,

        reply: oneshot::Sender<Result<PluginDrawerResponse, String>>,
    },

    InvokeAction {
        plugin_id: String,

        action_id: String,

        payload: Value,
    },

    LoadUi(String),

    SyncCatalog {
        force: bool,

        mark_seen: bool,
    },

    PreviewInstall {
        id: String,

        source: Option<String>,

        host: PluginHost,
    },

    PreviewUpdate {
        id: String,

        host: PluginHost,
    },

    ApplySafeUpdates,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInspectorDebugSnapshot {
    pub loaded_plugin_id: String,

    pub busy: bool,

    pub detail_loaded: bool,

    pub error: Option<String>,

    pub notice: Option<String>,

    pub raw_json_text: String,

    pub show_raw_json: bool,
}

#[derive(Debug)]
pub struct PluginSessionTap {
    rx: mpsc::UnboundedReceiver<PluginDispatchedEvent>,
}

impl PluginSessionTap {
    pub fn new(rx: mpsc::UnboundedReceiver<PluginDispatchedEvent>) -> Self {
        Self { rx }
    }

    pub fn try_recv(&mut self) -> Option<PluginDispatchedEvent> {
        self.rx.try_recv().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusiveSlotRow {
    pub slot: String,

    pub host: PluginHost,

    pub active_id: Option<String>,

    pub candidates: Vec<String>,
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

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PluginUpdateDiagnostic {
    #[serde(default)]
    pub switchable_source_id: Option<String>,

    #[serde(default)]
    pub replacement_id: Option<String>,

    #[serde(default)]
    pub replacement_name: Option<String>,

    #[serde(default)]
    pub replacement_source_id: Option<String>,

    #[serde(default)]
    pub replacement_is_local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalPluginsSnapshot {
    pub installed: Vec<InstalledPluginRow>,

    pub exclusive_slots: Vec<ExclusiveSlotRow>,

    pub update_count: usize,

    pub diagnostics: BTreeMap<String, PluginUpdateDiagnostic>,

    pub descriptions: BTreeMap<String, String>,

    pub icons: BTreeMap<String, String>,
}

impl LocalPluginsSnapshot {
    pub fn diagnostic(&self, id: &str) -> Option<&PluginUpdateDiagnostic> {
        self.diagnostics.get(id)
    }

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCenterSnapshot {
    pub installed: Vec<InstalledPluginRow>,

    pub catalog: Vec<CatalogPluginRow>,

    pub exclusive_slots: Vec<ExclusiveSlotRow>,

    pub update_count: usize,

    pub new_count: usize,
}

#[derive(Debug, Clone)]
pub struct PluginCenter {
    pub admin: AdminClient,
    pub agent: Option<Arc<LocalHost>>,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl PluginCenter {
    pub fn new(
        admin: AdminClient,
        agent: Option<Arc<LocalHost>>,
        data_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> Self {
        Self {
            admin,
            agent,
            data_dir,
            cache_dir,
        }
    }

    fn local_agent(&self) -> Result<&Arc<LocalHost>, PluginCenterError> {
        self.agent
            .as_ref()
            .ok_or(PluginCenterError::LocalUnavailable)
    }

    pub async fn local_snapshot(&self) -> Result<LocalPluginsSnapshot, PluginCenterError> {
        let (gw_plugins_res, gw_updates_res) =
            tokio::join!(self.admin.plugins(), self.admin.plugin_updates());
        let gw_plugins = gw_plugins_res.map_err(|e| PluginCenterError::Gateway(e.to_string()))?;

        let mut updates: BTreeMap<String, PluginUpdateStatus> = BTreeMap::new();
        for st in gw_updates_res.map_err(|e| PluginCenterError::Gateway(e.to_string()))? {
            updates.insert(st.id().to_string(), st);
        }
        if let Some(agent) = &self.agent {
            let raw = agent
                .check_updates_from_cache_json(&self.cache_dir)
                .map_err(|e| PluginCenterError::Local(e.to_string()))?;
            let local_updates: Vec<PluginUpdateStatus> = serde_json::from_value(raw)
                .map_err(|e| PluginCenterError::Decode(e.to_string()))?;
            for st in local_updates {
                updates.insert(st.id().to_string(), st);
            }
        }

        let mut installed = Vec::new();
        let mut descriptions = BTreeMap::new();
        let mut icons = BTreeMap::new();
        for p in gw_plugins {
            let slots: Vec<String> = p.slots.iter().map(|s| s.slot.clone()).collect();
            let active = matches!(p.state, PluginState::Active { .. });
            let state_label = match &p.state {
                PluginState::Active { .. } => "已激活".into(),
                PluginState::Inactive => "未启用".into(),
                PluginState::PendingConfirmation { .. } => "待确认".into(),
                PluginState::Rejected { .. } => "已拒绝".into(),
                PluginState::Quarantined => "异常停用".into(),
                PluginState::Failed { .. } => "加载失败".into(),
                _ => "未知".into(),
            };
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
                host: PluginHost::Gateway,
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

        if let Some(agent) = &self.agent {
            for p in agent.plugins() {
                let active = p.state == LocalState::Active;
                let state_label = match &p.state {
                    LocalState::Active => "已激活".into(),
                    LocalState::Inactive => "未启用".into(),
                    LocalState::PendingConfirmation { .. } => "待确认".into(),
                    LocalState::Rejected { .. } => "已拒绝".into(),
                    LocalState::Failed { .. } => "加载失败".into(),
                    _ => "未知".into(),
                };
                let pending_reasons = match &p.state {
                    LocalState::PendingConfirmation { reasons } => reasons.clone(),
                    _ => Vec::new(),
                };
                let update = updates.get(&p.id).cloned();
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
                    slots: p.slots,
                    host: PluginHost::Local,
                    source: p.source,
                    enabled: p.enabled,
                    active,
                    state_label,
                    sha256: p.sha256,
                    update,
                    can_rollback: p.can_rollback,
                    pinned,
                    pending_reasons,
                    capabilities: p.capabilities,
                });
            }
        }
        installed.sort_by(|a, b| a.id.cmp(&b.id));

        let exclusive_slots: Vec<ExclusiveSlotRow> = EXCLUSIVE_SLOTS
            .iter()
            .map(|slot| {
                let host = if *slot == "skills" {
                    PluginHost::Local
                } else {
                    PluginHost::Gateway
                };
                let candidates: Vec<String> = installed
                    .iter()
                    .filter(|p| p.slots.iter().any(|s| s == slot))
                    .map(|p| p.id.clone())
                    .collect();
                let active_id = installed
                    .iter()
                    .find(|p| p.active && p.slots.iter().any(|s| s == slot))
                    .map(|p| p.id.clone());
                ExclusiveSlotRow {
                    slot: (*slot).to_string(),
                    host,
                    active_id,
                    candidates,
                }
            })
            .collect();

        let update_count = installed
            .iter()
            .filter(|p| {
                !p.pinned && matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. }))
            })
            .count();

        let diagnostics: BTreeMap<String, PluginUpdateDiagnostic> = if let Some(agent) = &self.agent
        {
            let ids: Vec<String> = installed.iter().map(|p| p.id.clone()).collect();
            let raw = agent.plugin_update_diagnostics_json(&self.cache_dir, &ids);
            serde_json::from_value(raw).unwrap_or_default()
        } else {
            BTreeMap::new()
        };

        Ok(LocalPluginsSnapshot {
            installed,
            exclusive_slots,
            update_count,
            diagnostics,
            descriptions,
            icons,
        })
    }

    pub async fn cached_catalog(
        &self,
        mark_seen: bool,
    ) -> Result<RemoteCatalogSnapshot, PluginCenterError> {
        let resp = self
            .admin
            .plugin_catalog(None, mark_seen)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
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
        let icons = icons::load_cached_catalog_icons(&self.cache_dir, &catalog);
        Ok(RemoteCatalogSnapshot {
            catalog,
            new_count,
            last_synced_at: resp.last_synced_at,
            stale: resp.stale,
            sources: resp.sources,
            icons,
        })
    }

    pub async fn sync_catalog_icons(
        &self,
        remote: &RemoteCatalogSnapshot,
    ) -> Option<BTreeMap<String, String>> {
        let sources = self.admin.sources().await.ok()?.sources;
        icons::sync_missing_catalog_icons(
            &self.cache_dir,
            &self.data_dir,
            &remote.catalog,
            &sources,
        )
        .await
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

    pub async fn snapshot(
        &self,
        mark_seen: bool,
    ) -> Result<PluginCenterSnapshot, PluginCenterError> {
        let remote = self.sync_catalog(None, true, mark_seen).await?;
        let local = self.local_snapshot().await?;
        Ok(PluginCenterSnapshot {
            installed: local.installed,
            catalog: remote.catalog,
            exclusive_slots: local.exclusive_slots,
            update_count: local.update_count,
            new_count: remote.new_count,
        })
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use serde_json::Value;
    use zenpie_api::PluginUpdateStatus;

    use super::{InstalledPluginRow, PluginHost};

    pub(crate) fn sample_row(
        pinned: bool,
        update: Option<PluginUpdateStatus>,
    ) -> InstalledPluginRow {
        InstalledPluginRow {
            id: "provider-zenmux".into(),
            name: "ZenMux".into(),
            version: "1.0.1".into(),
            kind: "wasm".into(),
            slots: vec!["provider".into()],
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "已激活".into(),
            sha256: Some("oldsha".into()),
            update,
            can_rollback: false,
            pinned,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }
}
