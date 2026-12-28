#![forbid(unsafe_code)]

pub mod edit;
mod host;
mod skills_audit;
pub mod skills_discovery;
pub mod skills_external;
mod skills_library;
mod sync;

pub use host::{AgentSyncRecord, HostError, LocalApplyOutcome, LocalHost, LocalPlugin, LocalState};
pub use skills_external::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptExternalSkillResult, AdoptMode,
    AgentSkillRoot, ExternalSkill, ExternalSkillOrigin, ExternalSkillStatus,
    ImportSkillFilesRequest, SkillFolder, look_into_skill_folder, read_skill_folder_files,
};

pub use sync::{
    ChangeGroup, ChangeKind, DYNAMIC_SKILLS_ROUTER_NAME, FileChange, KeychainChange,
    KeychainRecord, KeychainStore, LauncherPlanOp, LauncherRollbackRecord, Preview, SKILL_MANIFEST,
    ShellWrapperPlanRequest, ShellWrapperStatus, SkillRefTable, SyncError, SyncExecutor,
    display_profile_path, is_dir_tree_empty, os_keychain,
};

/// Which of these programs the current user can start.
pub fn programs_on_this_machine(names: &[&str]) -> Vec<String> {
    use zenpie_host::wasm::{FsLocalProbe, LocalProbe};
    let Some(home) = zenpie_x::dirs::home_dir() else {
        return Vec::new();
    };
    let probe = FsLocalProbe::for_current_user(home);
    let allowed = zenpie_host::Capabilities {
        probe_binaries: names.iter().map(|n| n.to_string()).collect(),
        ..Default::default()
    };
    names
        .iter()
        .filter(|n| matches!(probe.probe_binary(&allowed, n), Ok(Some(_))))
        .map(|n| n.to_string())
        .collect()
}
