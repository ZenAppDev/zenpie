//! 跨设备配置与四维 Profile 安全同步引擎（13-cross-device-sync.md、ADR-0007）。
//!
//! 职责边界（位于 L0 `zenpie-x`，供 `zenpie-gateway` 与 `zenpie-desktop` / `zenpie-agent` 共享且严格零 C 编译）：
//! - [`crypto`]：独立 `SyncKey`（`zp-sync-v1-<base32>`）与 `enc:sync:v1:` `AES-256-GCM` 逐条 AAD 加密 + 未变零 Diff；
//! - [`paths`]：跨 OS 路径清洗/展开（`$HOME` / `$ZENPIE_HOME` / `$REPO_ROOT`）、规范 JSON/LF 序列化与硬排除守门；
//! - [`git`]：防钩子 RCE 加固的系统 `git` CLI 受控子进程封装与进程独占锁；
//! - [`plan`]：`config/sync.toml`、`state/sync-state.json` 与三方哈希漂移状态机（`Clean`/`RemoteAhead`/`LocalAhead`/`Converged`/`Conflict`）。

pub mod crypto;
pub mod git;
pub mod paths;
pub mod plan;

use thiserror::Error;

pub use crypto::{
    SYNC_ENVELOPE_PREFIX, SYNC_KEY_PREFIX, SecretsEnvelope, SyncCryptoError, SyncKey,
};
pub use git::{GitRunner, SyncLock};
pub use paths::{
    PathContext, canonical_json_bytes, is_hard_excluded, normalize_lf, resolve_path,
    resolve_value_paths, sanitize_path, sanitize_value_paths, sha256_hex,
};
pub use plan::{
    ConflictEntry, ConflictResolution, FileStatus, SyncConfig, SyncConflictPolicy, SyncManifest,
    SyncState, ThreeWayPlan, compute_three_way,
};

/// 跨设备同步统一错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SyncError {
    /// 未检测到系统 `git` 可执行文件。
    #[error("未检测到 `git` 命令，请安装后使用跨设备同步")]
    GitNotFound,
    /// `git` 子进程执行失败。
    #[error("git 执行失败（{cmd}）：{stderr}")]
    GitCommand {
        /// 子命令摘要。
        cmd: String,
        /// 标准错误输出（已脱敏）。
        stderr: String,
    },
    /// 远端有新提交导致非快进拒绝，需要拉取重算三方状态。
    #[error("远端分支已有新提交（non-fast-forward），需重新拉取合并")]
    NonFastForward,
    /// 同步锁被占用。
    #[error("另一同步任务正在运行，请稍后重试")]
    Busy,
    /// 同步尚未启用或未配置远端。
    #[error("跨设备同步未启用或未配置 remote_url")]
    NotConfigured,
    /// 存在未解决的三方冲突。
    #[error("存在 {0} 项未解决冲突，请先逐项裁决后再继续")]
    HasConflicts(usize),
    /// 端到端加密 / 解密失败（fail-closed）。
    #[error("凭据加解密失败：{0}")]
    DecryptFailed(String),
    /// 检测到无法归约为逻辑前缀的 OS 裸绝对路径（fail-closed）。
    #[error(
        "路径 `{0}` 为未映射的本机绝对路径，请改用 $HOME / $ZENPIE_HOME / $REPO_ROOT 或标为仅本机保留"
    )]
    UnmappedAbsolutePath(String),
    /// 触碰硬排除清单或非法相对路径。
    #[error("禁止同步受排除或非法路径：{0}")]
    ExcludedPath(String),
    /// 配置或状态格式错误。
    #[error("同步配置或状态无效：{0}")]
    Invalid(String),
    /// 文件系统 IO 错误。
    #[error("同步 IO 失败：{0}")]
    Io(String),
}

impl From<SyncCryptoError> for SyncError {
    fn from(value: SyncCryptoError) -> Self {
        Self::DecryptFailed(value.to_string())
    }
}
