use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
pub use zenpie_api::{SyncConflictPolicy, format_repo_slug, parse_repo_slug};

use super::SyncError;
use super::paths::canonical_json_bytes;
use crate::{atomic_write, load_json_or_quarantine};

pub const SYNC_SCHEMA_VERSION: u32 = 1;

fn default_schema_version() -> u32 {
    SYNC_SCHEMA_VERSION
}
fn default_branch() -> String {
    "main".into()
}
fn default_true() -> bool {
    true
}
fn default_auto_fetch_mins() -> u32 {
    15
}
fn default_proxy() -> String {
    "inherit".into()
}
fn default_manifest_format() -> String {
    "zenpie-sync".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub remote_url: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub sync_secrets: bool,
    #[serde(default)]
    pub sync_peers_template: bool,
    #[serde(default = "default_true")]
    pub sync_desktop_prefs: bool,
    #[serde(default = "default_true")]
    pub sync_agents_md: bool,
    #[serde(default = "default_auto_fetch_mins")]
    pub auto_fetch_interval_mins: u32,
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    #[serde(default)]
    pub conflict_policy: SyncConflictPolicy,
    #[serde(default = "default_proxy")]
    pub proxy: String,
}

impl Default for SyncConfig {
    fn default() -> Self {
        let device_name = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("zenpie-{}", std::env::consts::OS));
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            enabled: false,
            remote_url: String::new(),
            branch: default_branch(),
            device_name,
            sync_secrets: false,
            sync_peers_template: false,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: default_auto_fetch_mins(),
            auto_sync: true,
            conflict_policy: SyncConflictPolicy::LatestWins,
            proxy: default_proxy(),
        }
    }
}

impl SyncConfig {
    pub fn load(path: &Path) -> Result<Self, SyncError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(SyncError::Io(e.to_string())),
        };
        let cfg: Self = crate::toml_codec::from_str(&text)
            .map_err(|e| SyncError::Invalid(format!("解析 {} 失败：{e}", path.display())))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), SyncError> {
        self.validate()?;
        let text = crate::toml_codec::to_string_pretty(self)
            .map_err(|e| SyncError::Invalid(format!("序列化 sync.toml 失败：{e}")))?;
        atomic_write(path, text.as_bytes()).map_err(|e| SyncError::Io(e.to_string()))
    }

    pub fn validate(&self) -> Result<(), SyncError> {
        if self.schema_version != SYNC_SCHEMA_VERSION {
            return Err(SyncError::Invalid(format!(
                "不支持的 sync.toml schema_version {}",
                self.schema_version
            )));
        }
        if self.branch.trim().is_empty() || self.branch.contains("..") || self.branch.contains(' ')
        {
            return Err(SyncError::Invalid(format!(
                "非法的同步分支名 `{}`",
                self.branch
            )));
        }
        let url = self.remote_url.trim();
        let is_http = url
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            || url
                .get(..8)
                .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
        if is_http
            && let Some((_, rest)) = url.split_once("://")
            && rest.split('/').next().is_some_and(|a| a.contains('@'))
        {
            return Err(SyncError::Invalid(
                "仓库地址严禁内联用户名或访问令牌，请在同步设置中单独填写 Token（保存于 .zenpie/data/sync-git.token）".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_manifest_format")]
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_key_fingerprint: Option<String>,
    #[serde(default)]
    pub last_device: String,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub file_updated_at: BTreeMap<String, u64>,
}

impl Default for SyncManifest {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            format: default_manifest_format(),
            sync_key_fingerprint: None,
            last_device: String::new(),
            updated_at: 0,
            file_updated_at: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Clean,
    RemoteAhead,
    LocalAhead,
    Converged,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    KeepLocal,
    AcceptRemote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConflictEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_hash: Option<String>,
    #[serde(default)]
    pub local_preview: String,
    #[serde(default)]
    pub remote_preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_remote_commit: Option<String>,
    #[serde(default)]
    pub base_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub local_file_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub local_file_updated_at: BTreeMap<String, u64>,
    #[serde(default)]
    pub pending_conflicts: Vec<ConflictEntry>,
    #[serde(default)]
    pub resolutions: BTreeMap<String, ConflictResolution>,
    #[serde(default)]
    pub local_path_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub pending_install_plugins: Vec<String>,
    #[serde(default)]
    pub pending_agent_active: Vec<String>,
    #[serde(default)]
    pub pending_sync_agents: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, crate::json::Value>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            last_synced_commit: None,
            last_synced_at: None,
            last_remote_commit: None,
            base_hashes: BTreeMap::new(),
            local_file_hashes: BTreeMap::new(),
            local_file_updated_at: BTreeMap::new(),
            pending_conflicts: Vec::new(),
            resolutions: BTreeMap::new(),
            local_path_overrides: BTreeMap::new(),
            pending_install_plugins: Vec::new(),
            pending_agent_active: Vec::new(),
            pending_sync_agents: Vec::new(),
            agents: BTreeMap::new(),
        }
    }
}

impl SyncState {
    pub fn load(path: &Path) -> Self {
        load_json_or_quarantine::<Self>(path).0
    }

    pub fn save(&self, path: &Path) -> Result<(), SyncError> {
        let mut merged = self.clone();
        if path.is_file() {
            merged.agents = Self::load(path).agents;
        }
        let val = crate::json::to_value(&merged).map_err(|e| SyncError::Invalid(e.to_string()))?;
        atomic_write(path, &canonical_json_bytes(&val)).map_err(|e| SyncError::Io(e.to_string()))
    }

    pub fn save_agents(
        path: &Path,
        agents: BTreeMap<String, crate::json::Value>,
    ) -> Result<(), SyncError> {
        let mut state = Self::load(path);
        state.agents = agents;
        let val = crate::json::to_value(&state).map_err(|e| SyncError::Invalid(e.to_string()))?;
        atomic_write(path, &canonical_json_bytes(&val)).map_err(|e| SyncError::Io(e.to_string()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ThreeWayPlan {
    pub statuses: BTreeMap<String, FileStatus>,
    pub remote_ahead: Vec<String>,
    pub local_ahead: Vec<String>,
    pub converged: Vec<String>,
    pub conflicts: Vec<ConflictEntry>,
}
