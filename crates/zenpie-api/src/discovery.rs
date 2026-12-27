use deser::{Deserialize, Serialize};
use zenpie_abi::json::Value;

use crate::default_true;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourceInfo {
    pub id: String,
    #[deser(default)]
    pub name: String,
    pub repository: String,
    pub index_url: String,
    #[deser(default = default_true())]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourcesList {
    pub schema_version: u32,
    #[deser(default)]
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
    #[deser(default)]
    pub description: String,
    #[deser(default)]
    pub license: Option<String>,
    pub path: String,
    pub version: String,
    pub tag: String,
    pub abi_version: String,
    #[deser(default)]
    pub decl_version: Option<String>,
    #[deser(default)]
    pub min_host_version: Option<String>,
    pub kind: String,
    #[deser(default)]
    pub targets: Vec<String>,
    #[deser(default)]
    pub slots: Vec<RegistrySlot>,
    #[deser(default)]
    pub icon: Option<String>,
    #[deser(default)]
    pub detail: String,
    #[deser(default)]
    pub published_at: String,
    #[deser(default)]
    pub summary: Option<String>,
    #[deser(default)]
    pub changelog_url: Option<String>,
    #[deser(default)]
    pub deprecated: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiscoveredPlugin {
    pub source_id: String,
    pub entry: RegistryEntryInfo,
    pub installed: bool,
    pub new_in_registry: bool,
    #[deser(default)]
    pub incompatible: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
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
    #[deser(default)]
    pub outcome: String,
    #[deser(default)]
    pub fetched_at: Option<u64>,
    #[deser(default)]
    pub revision: Option<u64>,
    #[deser(default)]
    pub stale: bool,
    #[deser(default)]
    pub rate_limit_until: Option<u64>,
    #[deser(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct PluginCatalogResponse {
    pub plugins: Vec<DiscoveredPlugin>,
    pub new: usize,
    pub last_synced_at: Option<u64>,
    pub stale: bool,
    pub sources: Vec<SourceSyncInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct PluginSyncRequest {
    pub source: Option<String>,
    pub force: bool,
    pub mark_seen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct PluginSyncResponse {
    pub synced: usize,
    pub skipped_fresh: usize,
    pub new: usize,
    pub last_synced_at: Option<u64>,
    pub sources: Vec<SourceSyncInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct StorageStats {
    pub home_dir: String,
    pub source_bytes: u64,
    pub cache_bytes: u64,
    pub logs_bytes: u64,
    pub state_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ClearCacheResult {
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[deser(tag = "status", rename_all = "snake_case")]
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
        #[deser(default)]
        summary: Option<String>,
        #[deser(default)]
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
#[deser(default)]
pub struct CapabilityDiff {
    pub http_allow_hosts: Vec<String>,
    pub allow_private_network: bool,
    pub allow_local_http: bool,
    pub mcp_stdio: bool,
    pub use_slots: Vec<String>,
    pub storage: bool,
    pub agent_paths: Vec<String>,
    pub local_import_paths: Vec<String>,
    pub probe_binaries: Vec<String>,
    pub shell_wrapper: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginUpdateDiff {
    pub id: String,
    pub repository: String,
    #[deser(default)]
    pub from_version: Option<String>,
    pub to_version: String,
    #[deser(default)]
    pub old_combined_sha256: Option<String>,
    pub new_combined_sha256: String,
    pub package_sha256: String,
    #[deser(default)]
    pub added: CapabilityDiff,
    #[deser(default)]
    pub capabilities: Value,
    pub kind: String,
    #[deser(default)]
    pub kind_escalated: bool,
    #[deser(default)]
    pub requires_individual_confirmation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApplyUpdateResult {
    pub applied: bool,
    #[deser(default)]
    pub id: Option<String>,
    #[deser(default)]
    pub version: Option<String>,
    #[deser(default)]
    pub rolled_back: Option<String>,
    #[deser(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RollbackResult {
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BatchUpdateReviewItem {
    pub id: String,
    pub version: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BatchUpdateFailedItem {
    pub id: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct SafeBatchUpdateResult {
    pub applied: Vec<ApplyUpdateResult>,
    pub needs_individual_review: Vec<BatchUpdateReviewItem>,
    pub failed: Vec<BatchUpdateFailedItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct CatalogIconsResponse {
    pub icons: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct InstallRecommendedRequest {
    pub ids: Vec<String>,
}
