#![forbid(unsafe_code)]

pub mod edit;
mod host;
mod skills_audit;
pub mod skills_discovery;
pub mod skills_external;
mod skills_library;
mod skills_update;
mod sync;

pub use host::{AgentSyncRecord, HostError, LocalApplyOutcome, LocalHost, LocalPlugin, LocalState};
pub use skills_external::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptExternalSkillResult, AdoptMode,
    AgentSkillRoot, ExternalSkill, ExternalSkillOrigin, ExternalSkillStatus,
    ImportSkillFilesRequest,
};
pub use zenpie_x::skill_folder::{SkillFolder, look_into_skill_folder, read_skill_folder_files};

pub use sync::{
    ChangeGroup, ChangeKind, DYNAMIC_SKILLS_ROUTER_NAME, FileChange, KeychainChange,
    KeychainRecord, KeychainStore, LauncherPlanOp, LauncherRollbackRecord, Preview, SKILL_MANIFEST,
    ShellWrapperPlanRequest, ShellWrapperStatus, SkillRefTable, SyncError, SyncExecutor,
    display_profile_path, is_dir_tree_empty, os_keychain,
};
