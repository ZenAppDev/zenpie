#![forbid(unsafe_code)]

pub mod edit;
mod host;
pub mod skills_discovery;
pub mod skills_external;
mod skills_library;
mod sync;

pub use host::{AgentSyncRecord, HostError, LocalApplyOutcome, LocalHost, LocalPlugin, LocalState};
pub use skills_external::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptExternalSkillResult, AdoptMode,
    AgentSkillRoot, ExternalSkill, ExternalSkillOrigin, ExternalSkillStatus,
};

pub use sync::{
    ChangeGroup, ChangeKind, DEFAULT_DIFF_MAX_BYTES, DYNAMIC_SKILLS_ROUTER_NAME, FileChange,
    KeychainChange, KeychainRecord, KeychainStore, LauncherPlanOp, LauncherRollbackRecord,
    LoadedFileDiff, Preview, SKILL_MANIFEST, ShellWrapperPlanRequest, ShellWrapperStatus,
    SkillChangeSummary, SkillRefTable, SyncError, SyncExecutor, display_profile_path,
    is_dir_tree_empty, os_keychain,
};
