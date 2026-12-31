use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use zenpie_decl::{AgentLaunchSpec, LoadMode, Targets};

use crate::default_true;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentOwnershipMode {
    #[default]
    Private,
    Merge,
    FullTakeover,
}

impl AgentOwnershipMode {
    pub const DEFAULT_TAKEOVER: Self = Self::FullTakeover;

    pub fn as_plan_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Merge => "merge",
            Self::FullTakeover => "full_takeover",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Private => "未接管",
            Self::Merge => "合并本地",
            Self::FullTakeover => "覆盖本地",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSyncPolicy {
    pub mode: AgentOwnershipMode,
    #[serde(default = "default_true")]
    pub sync_models: bool,
    #[serde(default = "default_true")]
    pub sync_mcp: bool,
    #[serde(default = "default_true")]
    pub sync_skills: bool,
    #[serde(default = "default_true")]
    pub sync_rules: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picked_models: Option<Vec<String>>,
    pub tier_rows_hidden: bool,
    #[serde(default = "default_true")]
    pub yolo_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_attribution: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tier_models: BTreeMap<String, String>,
}

impl AgentSyncPolicy {
    pub fn shows_model(&self, model_id: &str) -> bool {
        match &self.picked_models {
            Some(picked) => picked.iter().any(|id| id == model_id),
            None => !self.hidden_models.iter().any(|id| id == model_id),
        }
    }
}

impl Default for AgentSyncPolicy {
    fn default() -> Self {
        Self {
            mode: AgentOwnershipMode::default(),
            sync_models: true,
            sync_mcp: true,
            sync_skills: true,
            sync_rules: true,
            default_model: None,
            reasoning_effort: None,
            hidden_models: Vec::new(),
            picked_models: None,
            tier_rows_hidden: false,
            yolo_mode: false,
            commit_attribution: None,
            tier_models: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentModelDetail {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GlobalRulesSnapshot {
    pub path: PathBuf,
    pub exists: bool,
    pub content: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentRulesSupport {
    pub global_path: Option<String>,
    pub workspace_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentPrivateState {
    pub has_rules_file: bool,
    pub has_private_rules: bool,
    pub has_managed_rules: bool,
    pub private_mcp_names: Vec<String>,
    pub private_skill_names: Vec<String>,
    pub managed_skill_names: Vec<String>,
    pub skills_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentLaunchUiStatus {
    pub agent_id: String,
    pub binary: String,
    pub installed_profiles: Vec<String>,
    pub drifted_profiles: Vec<String>,
    pub launcher_active: bool,
    pub capability_granted: bool,
    pub has_api_key: bool,
}

impl AgentLaunchUiStatus {
    pub fn is_active(&self) -> bool {
        self.launcher_active
            && !self.installed_profiles.is_empty()
            && self.drifted_profiles.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentAuthDelivery {
    pub kind: String,
    pub agent_key_id: String,
    pub notice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentModelSupport {
    #[default]
    Sync,
    Manual,
    None,
}

impl AgentModelSupport {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sync" => Some(Self::Sync),
            "manual" => Some(Self::Manual),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Manual => "manual",
            Self::None => "none",
        }
    }

    pub const fn supports_model_sync(self) -> bool {
        matches!(self, Self::Sync)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentCapabilities {
    pub model_support: AgentModelSupport,
    pub supports_mcp: bool,
    pub supports_reasoning_effort: bool,
    pub progressive_skills: bool,
    pub rules_paths: Vec<String>,
    pub skills_dir: Option<String>,
    pub launch: Option<AgentLaunchSpec>,
    pub auth_delivery: Option<AgentAuthDelivery>,
}

impl Default for AgentCapabilities {
    fn default() -> Self {
        Self {
            model_support: AgentModelSupport::Sync,
            supports_mcp: true,
            supports_reasoning_effort: true,
            progressive_skills: true,
            rules_paths: Vec::new(),
            skills_dir: None,
            launch: None,
            auth_delivery: None,
        }
    }
}

impl AgentCapabilities {
    pub const fn supports_model_sync(&self) -> bool {
        self.model_support.supports_model_sync()
    }

    pub const fn supports_model_config(&self) -> bool {
        !matches!(self.model_support, AgentModelSupport::None)
    }

    pub const fn supports_effort(&self) -> bool {
        self.supports_model_sync() && self.supports_reasoning_effort
    }

    pub const fn supports_launch(&self) -> bool {
        self.launch.is_some()
    }

    pub fn primary_rules_filename(&self) -> Option<&str> {
        self.rules_paths
            .iter()
            .find(|p| !p.starts_with("$WORKSPACE/"))
            .or_else(|| self.rules_paths.first())
            .and_then(|p| p.rsplit('/').next())
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentLabelEntry {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub aliases: Vec<String>,
    pub skills_dir: Option<String>,
    pub auth_delivery: Option<AgentAuthDelivery>,
    pub launch: Option<AgentLaunchSpec>,
    pub binary: Option<String>,
    pub capabilities: AgentCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentRowDto {
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    pub active: bool,
    pub detected: bool,
    pub binary_path: Option<String>,
    pub last_snapshot: Option<String>,
    pub rules_support: AgentRulesSupport,
    pub private_state: AgentPrivateState,
    pub policy: AgentSyncPolicy,
    pub launch_status: Option<AgentLaunchUiStatus>,
    pub capabilities: AgentCapabilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    pub synced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SaveAgentPolicyResponse {
    pub rows: Vec<AgentRowDto>,
    pub snapshot: Option<String>,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentProbePendingRequest {
    pub policy: AgentSyncPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentProbePendingResponse {
    pub has_changes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentPreviewChangesRequest {
    pub policy: AgentSyncPolicy,
    #[serde(default)]
    pub applied: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentFileChangeDto {
    pub path: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    #[serde(default)]
    pub is_binary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentPreviewChangesResponse {
    pub agent: String,
    pub changes: Vec<AgentFileChangeDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentRollbackRequest {
    pub snapshot: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentRollbackResponse {
    pub rows: Vec<AgentRowDto>,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentLaunchCmdResponse {
    pub display_name: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentContextCapRequest {
    pub cap: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalSkillOrigin {
    pub source_label: String,
    pub agent_id: Option<String>,
    pub path: PathBuf,
    pub is_symlink: bool,
    pub link_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExternalSkillStatus {
    Unmanaged,
    BrokenLink { reason: String },
    InvalidSkill { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub primary_path: PathBuf,
    pub origins: Vec<ExternalSkillOrigin>,
    pub status: ExternalSkillStatus,
    pub file_count: usize,
    pub total_bytes: u64,
    pub already_in_library: bool,
    pub skill_md_preview: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptMode {
    #[default]
    MoveIntoManaged,
    CopyOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptConflictPolicy {
    #[default]
    Reject,
    Rename,
    OverwriteLocal,
}

fn default_adopt_load_mode() -> LoadMode {
    LoadMode::Dynamic
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptExternalSkillRequest {
    pub source_path: PathBuf,
    #[serde(default)]
    pub skill_id: Option<String>,
    #[serde(default)]
    pub desired_id: Option<String>,
    #[serde(default)]
    pub origins_to_migrate: Vec<PathBuf>,
    #[serde(default)]
    pub mode: AdoptMode,
    #[serde(default)]
    pub conflict_policy: AdoptConflictPolicy,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default = "default_adopt_load_mode")]
    pub load_mode: LoadMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptExternalSkillResult {
    pub id: String,
    pub managed_rel_path: String,
    pub files_copied: usize,
    pub snapshot_id: Option<String>,
    pub migrated_origins: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSkillFilesRequest {
    pub desired_id: String,
    pub files: BTreeMap<String, Vec<u8>>,
    #[serde(default)]
    pub conflict_policy: AdoptConflictPolicy,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default = "default_adopt_load_mode")]
    pub load_mode: LoadMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ExternalSkillCleanupRequest {
    RemoveBrokenLink { path: PathBuf },
    RemoveInvalidLocal { path: PathBuf },
    DeleteExternal { name: String, paths: Vec<PathBuf> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchHit {
    pub name: String,
    #[serde(rename = "source", alias = "repository")]
    pub repository: String,
    #[serde(alias = "skillId")]
    pub skill_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SearchPage {
    pub data: Vec<SearchHit>,
    pub fetched_at: u64,
    pub stale: bool,
    pub offline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillFindingDto {
    pub path: String,
    pub line: Option<usize>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RepositorySkillsDto {
    pub session_id: String,
    pub repository: String,
    pub commit: String,
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillReviewDto {
    pub session_id: String,
    pub name: String,
    pub subpath: String,
    pub commit: String,
    pub sha256: String,
    pub paths: Vec<String>,
    pub findings: Vec<SkillFindingDto>,
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillsSearchRequest {
    pub query: String,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillsDiscoverRequest {
    pub repository: String,
    #[serde(default)]
    pub skill: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillsReviewRequest {
    pub discovery_id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillsConfirmRequest {
    #[serde(default)]
    pub plugin: Option<String>,
    pub review_id: String,
    #[serde(default)]
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillsBatchInstallRequest {
    #[serde(default)]
    pub plugin: Option<String>,
    pub discovery_id: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillsBatchInstallResponse {
    pub installed: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillsWarningsRequest {
    pub discovery_id: String,
    #[serde(default)]
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillsSummariesRequest {
    pub discovery_id: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillSafeUpdateItem {
    pub id: String,
    pub repository: String,
    pub from_commit: Option<String>,
    pub to_commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillSafeUpdateReviewItem {
    pub id: String,
    pub repository: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillSafeUpdateFailedItem {
    pub id: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillsSafeUpdateResponse {
    pub bound: Vec<SkillSafeUpdateItem>,
    pub updated: Vec<SkillSafeUpdateItem>,
    pub needs_review: Vec<SkillSafeUpdateReviewItem>,
    pub failed: Vec<SkillSafeUpdateFailedItem>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yolo_mode_defaults_false_but_legacy_saved_json_defaults_true() {
        assert!(!AgentSyncPolicy::default().yolo_mode);
        let saved: AgentSyncPolicy =
            crate::json::from_str(r#"{"mode":"merge"}"#).expect("parse legacy policy");
        assert_eq!(saved.mode, AgentOwnershipMode::Merge);
        assert!(
            saved.yolo_mode,
            "legacy policy missing yolo_mode field must deserialize as true"
        );
        let explicit_off: AgentSyncPolicy =
            crate::json::from_str(r#"{"mode":"merge","yolo_mode":false}"#).expect("parse explicit");
        assert!(!explicit_off.yolo_mode);
    }
}
