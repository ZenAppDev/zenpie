pub mod crypto;
pub mod lock;
pub mod paths;
pub mod plan;

use thiserror::Error;

pub use crypto::{
    SYNC_ENVELOPE_PREFIX, SYNC_KEY_PREFIX, SecretsEnvelope, SyncCryptoError, SyncKey,
};
pub use lock::SyncLock;
pub use paths::{
    PathContext, canonical_json_bytes, is_hard_excluded, normalize_lf, resolve_path,
    resolve_value_paths, sanitize_path, sanitize_value_paths, sha256_hex,
};
pub use plan::{
    ConflictEntry, ConflictResolution, FileStatus, SyncConfig, SyncConflictPolicy, SyncManifest,
    SyncState, ThreeWayPlan, format_repo_slug, parse_repo_slug,
};

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SyncError {
    #[error("尚未安装或启用远程同步插件，请前往「插件管理」安装并启用同步插件")]
    PluginNotInstalled,
    #[error("远程同步失败：{0}")]
    RemoteTransport(String),
    #[error("远端分支已有新提交（non-fast-forward），需重新拉取合并")]
    NonFastForward,
    #[error("另一同步任务正在运行，请稍后重试")]
    Busy,
    #[error("跨设备同步未启用或未配置 remote_url")]
    NotConfigured,
    #[error("存在 {0} 项未解决冲突，请先逐项裁决后再继续")]
    HasConflicts(usize),
    #[error("凭据加解密失败：{0}")]
    DecryptFailed(String),
    #[error(
        "路径 `{0}` 为未映射的本机绝对路径，请改用 $HOME / $ZENPIE_HOME / $REPO_ROOT 或标为仅本机保留"
    )]
    UnmappedAbsolutePath(String),
    #[error("禁止同步受排除或非法路径：{0}")]
    ExcludedPath(String),
    #[error("同步配置或状态无效：{0}")]
    Invalid(String),
    #[error("同步 IO 失败：{0}")]
    Io(String),
}

impl From<SyncCryptoError> for SyncError {
    fn from(value: SyncCryptoError) -> Self {
        Self::DecryptFailed(value.to_string())
    }
}
