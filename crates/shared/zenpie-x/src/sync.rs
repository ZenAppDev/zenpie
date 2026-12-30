pub mod crypto;
pub mod lock;
pub mod paths;
pub mod plan;

pub use crypto::{
    SYNC_ENVELOPE_PREFIX, SYNC_KEY_PREFIX, SecretsEnvelope, SyncCryptoError, SyncKey,
};
pub use lock::SyncLock;
pub use paths::{
    PathContext, canonical_json_bytes, is_hard_excluded, normalize_lf, resolve_path,
    resolve_value_paths, sanitize_path, sanitize_value_paths, sha256_hex,
};
pub use plan::{
    ConflictEntry, ConflictResolution, FileStatus, SyncConfig, SyncManifest, SyncState,
    ThreeWayPlan,
};
pub use zenpie_api::{SyncConflictPolicy, format_repo_slug, parse_repo_slug};

#[derive(Debug)]
#[non_exhaustive]
pub enum SyncError {
    PluginNotInstalled,
    RemoteTransport(String),
    NonFastForward,
    Busy,
    NotConfigured,
    HasConflicts(usize),
    DecryptFailed(String),
    UnmappedAbsolutePath(String),
    ExcludedPath(String),
    Invalid(String),
    Io(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PluginNotInstalled => {
                f.write_str("尚未安装或启用远程同步插件，请前往「插件管理」安装并启用同步插件")
            }
            Self::RemoteTransport(v0) => write!(f, "远程同步失败：{v0}"),
            Self::NonFastForward => {
                f.write_str("远端分支已有新提交（non-fast-forward），需重新拉取合并")
            }
            Self::Busy => f.write_str("另一同步任务正在运行，请稍后重试"),
            Self::NotConfigured => f.write_str("跨设备同步未启用或未配置 remote_url"),
            Self::HasConflicts(v0) => write!(f, "存在 {v0} 项未解决冲突，请先逐项裁决后再继续"),
            Self::DecryptFailed(v0) => write!(f, "凭据加解密失败：{v0}"),
            Self::UnmappedAbsolutePath(v0) => write!(
                f,
                "路径 `{v0}` 为未映射的本机绝对路径，请改用 $HOME / $ZENPIE_HOME / $REPO_ROOT 或标为仅本机保留"
            ),
            Self::ExcludedPath(v0) => write!(f, "禁止同步受排除或非法路径：{v0}"),
            Self::Invalid(v0) => write!(f, "同步配置或状态无效：{v0}"),
            Self::Io(v0) => write!(f, "同步 IO 失败：{v0}"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<SyncCryptoError> for SyncError {
    fn from(value: SyncCryptoError) -> Self {
        Self::DecryptFailed(value.to_string())
    }
}
