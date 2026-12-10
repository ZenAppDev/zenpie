//! 桌面端内嵌的本地加载器：运行 `skills` 与各 `agent.*` 插件，并安全执行它们输出的 `SyncPlan`。

#![forbid(unsafe_code)]

mod host;
pub mod skills_discovery;
mod skills_library;
mod sync;

pub use host::{AgentSyncRecord, HostError, LocalApplyOutcome, LocalHost, LocalPlugin, LocalState};

pub use sync::{
    FileChange, KeychainChange, Preview, SKILL_MANIFEST, SyncError, SyncExecutor, keychain_ops,
};
