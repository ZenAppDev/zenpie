use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::default_true;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourceInfo {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub repository: String,
    pub index_url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourcesList {
    pub schema_version: u32,
    #[serde(default)]
    pub sources: Vec<SourceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RegistrySlot {
    pub slot: String,
    pub cardinality: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RegistryEntryInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub license: Option<String>,
    pub path: String,
    pub version: String,
    pub tag: String,
    pub abi_version: String,
    #[serde(default)]
    pub decl_version: Option<String>,
    #[serde(default)]
    pub min_host_version: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub slots: Vec<RegistrySlot>,
    pub download_url: String,
    pub sha256: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub changelog_url: Option<String>,
    #[serde(default)]
    pub deprecated: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiscoveredPlugin {
    pub source_id: String,
    pub entry: RegistryEntryInfo,
    pub installed: bool,
    pub new_in_registry: bool,
    #[serde(default)]
    pub incompatible: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiscoverResponse {
    #[serde(default)]
    pub plugins: Vec<DiscoveredPlugin>,
    #[serde(default)]
    pub new: usize,
    #[serde(default)]
    pub sources: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CacheMode {
    CacheOnly,
    #[default]
    Swr,
    ForceRefresh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourceSyncInfo {
    pub source: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub fetched_at: Option<u64>,
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub rate_limit_until: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginCatalogResponse {
    #[serde(default)]
    pub plugins: Vec<DiscoveredPlugin>,
    #[serde(default)]
    pub new: usize,
    #[serde(default)]
    pub last_synced_at: Option<u64>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub sources: Vec<SourceSyncInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginSyncRequest {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub mark_seen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginSyncResponse {
    #[serde(default)]
    pub synced: usize,
    #[serde(default)]
    pub skipped_fresh: usize,
    #[serde(default)]
    pub new: usize,
    #[serde(default)]
    pub last_synced_at: Option<u64>,
    #[serde(default)]
    pub sources: Vec<SourceSyncInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StorageStats {
    #[serde(default)]
    pub home_dir: String,
    #[serde(default)]
    pub source_bytes: u64,
    #[serde(default)]
    pub cache_bytes: u64,
    #[serde(default)]
    pub logs_bytes: u64,
    #[serde(default)]
    pub state_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClearCacheResult {
    #[serde(default)]
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginUpdateStatus {
    UpToDate {
        id: String,
        installed: String,
    },
    UpdateAvailable {
        id: String,
        installed: String,
        latest: String,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        changelog_url: Option<String>,
    },
    UpdateIncompatible {
        id: String,
        installed: String,
        latest: String,
        reason: String,
    },
    Pinned {
        id: String,
        installed: String,
    },
    LocalOnly {
        id: String,
    },
    SourceUnavailable {
        id: String,
        reason: String,
    },
    Rejected {
        id: String,
        reason: String,
    },
}

impl PluginUpdateStatus {
    pub fn id(&self) -> &str {
        match self {
            Self::UpToDate { id, .. }
            | Self::UpdateAvailable { id, .. }
            | Self::UpdateIncompatible { id, .. }
            | Self::Pinned { id, .. }
            | Self::LocalOnly { id }
            | Self::SourceUnavailable { id, .. }
            | Self::Rejected { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDiff {
    #[serde(default)]
    pub http_allow_hosts: Vec<String>,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    pub allow_local_http: bool,
    #[serde(default)]
    pub mcp_stdio: bool,
    #[serde(default)]
    pub use_slots: Vec<String>,
    #[serde(default)]
    pub storage: bool,
    #[serde(default)]
    pub agent_paths: Vec<String>,
    #[serde(default)]
    pub local_import_paths: Vec<String>,
    #[serde(default)]
    pub probe_binaries: Vec<String>,
    #[serde(default)]
    pub shell_wrapper: bool,
}

impl CapabilityDiff {
    pub fn is_empty(&self) -> bool {
        self.http_allow_hosts.is_empty()
            && !self.allow_private_network
            && !self.allow_local_http
            && !self.mcp_stdio
            && self.use_slots.is_empty()
            && !self.storage
            && self.agent_paths.is_empty()
            && self.local_import_paths.is_empty()
            && self.probe_binaries.is_empty()
            && !self.shell_wrapper
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginUpdateDiff {
    pub id: String,
    pub repository: String,
    #[serde(default)]
    pub from_version: Option<String>,
    pub to_version: String,
    #[serde(default)]
    pub old_combined_sha256: Option<String>,
    pub new_combined_sha256: String,
    pub package_sha256: String,
    #[serde(default)]
    pub added: CapabilityDiff,
    #[serde(default)]
    pub capabilities: Value,
    pub kind: String,
    #[serde(default)]
    pub kind_escalated: bool,
    #[serde(default)]
    pub requires_individual_confirmation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApplyUpdateResult {
    pub applied: bool,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub rolled_back: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RollbackResult {
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RebindSourceResult {
    pub source_id: String,
}
