//! 桌面端内嵌的本地加载器：运行 `skills` 与各 `agent.*` 插件，并安全执行它们输出的 `SyncPlan`。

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
    ExternalSkill, ExternalSkillOrigin, ExternalSkillStatus,
};

pub use sync::{
    DriftPolicy, FileChange, KeychainChange, Preview, SKILL_MANIFEST, SyncError, SyncExecutor,
    keychain_ops,
};
