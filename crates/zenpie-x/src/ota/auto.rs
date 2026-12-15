//! 共享更新偏好（`<config>/update-prefs.json`）与网关空闲自动重启更新护栏状态机。
//!
//! 桌面端（`zenpie --gui` / 托盘后台）与无头网关（`zenpie serve`）共用同一份偏好与退避策略：
//! - `auto_apply_when_idle` 默认开启：检测到新版本后自动下载校验，并在网关连续空闲
//!   `DEFAULT_IDLE_AUTO_UPDATE_SECS`（60 秒）且无阻塞交互时静默重启应用；
//! - [`IdleAutoUpdateGuard`] 实施 `5m -> 15m -> 60m` 指数退避，单版本最多自动尝试
//!   [`MAX_AUTO_APPLY_FAILURES`]（3 次），遇到 [`OtaError::TargetNotWritable`] 立即会话内暂停，
//!   配合磁盘级 [`super::MAX_PENDING_ATTEMPTS`] 彻底避免反复重启死循环。

use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{OtaError, UpdateChannel};
use crate::dirs::Dirs;

/// 更新偏好配置文件名（位于 `<config>/update-prefs.json`）。
pub const UPDATE_PREFS_FILE: &str = "update-prefs.json";

/// 默认触发空闲自动重启更新所需的网关连续空闲秒数（60 秒，避免打断多轮 Agent 工具调用间隙）。
pub const DEFAULT_IDLE_AUTO_UPDATE_SECS: u64 = 60;

/// 同一目标版本连续自动应用失败的熔断上限（达到后本会话内暂停该版本自动重启，需新版本或手动重试）。
pub const MAX_AUTO_APPLY_FAILURES: u32 = 3;

/// 自动更新偏好设置（桌面端与无头 `zenpie serve` 共享）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreferences {
    /// 启动与定时检查更新（仅只读 HTTPS，零遥测）。
    #[serde(default = "default_true")]
    pub auto_check: bool,
    /// 自动后台下载已校验更新包（默认关闭；当 `auto_apply_when_idle` 开启时也会自动后台预下载）。
    #[serde(default)]
    pub auto_download: bool,
    /// 网关连续空闲时自动下载并静默重启应用已校验更新（默认开启）。
    #[serde(default = "default_true")]
    pub auto_apply_when_idle: bool,
    /// 自动更新未锁定且无需新增权限的常规插件（默认关闭；遵循 ADR-0013，涉及新增权限或本地原生插件时绝不自动应用）。
    #[serde(default)]
    pub auto_update_plugins: bool,
    /// 软件更新通道（默认稳定版；显式开启后接收 `-rc.N` 预发布候选版）。
    #[serde(default)]
    pub channel: UpdateChannel,
}

fn default_true() -> bool {
    true
}

impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            auto_apply_when_idle: true,
            auto_update_plugins: false,
            channel: UpdateChannel::Stable,
        }
    }
}

impl UpdatePreferences {
    /// 当前配置是否应在发现新版本时自动后台下载并暂存。
    ///
    /// 当 `auto_apply_when_idle` 开启（且未关闭 `auto_check`）时自动启用后台预下载，
    /// 即使旧版 `update-prefs.json` 中 `auto_download` 为 `false` 也能开箱完成空闲自动更新。
    pub const fn should_auto_download(&self) -> bool {
        self.auto_download || (self.auto_check && self.auto_apply_when_idle)
    }

    /// 从 `<dir>/update-prefs.json` 读取（损坏时备份 `.corrupt.<ts>` 并回退默认值）。
    pub fn load(dir: &Path) -> Self {
        let (prefs, _) = crate::load_json_or_quarantine::<Self>(&dir.join(UPDATE_PREFS_FILE));
        prefs
    }

    /// 从 `<config>/update-prefs.json` 读取（损坏时备份 `.corrupt.<ts>` 并回退默认值）。
    pub fn load_from_dirs(dirs: &Dirs) -> Self {
        let (prefs, _) = crate::load_json_or_quarantine::<Self>(&dirs.update_prefs_path());
        prefs
    }

    /// 原子保存偏好至 `<dir>/update-prefs.json`。
    pub fn save(&self, dir: &Path) -> Result<(), OtaError> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| OtaError::Io(e.to_string()))?;
        crate::atomic_write(&dir.join(UPDATE_PREFS_FILE), &bytes)
            .map_err(|e| OtaError::Io(e.to_string()))
    }

    /// 原子保存偏好至 `<config>/update-prefs.json`。
    pub fn save_to_dirs(&self, dirs: &Dirs) -> Result<(), OtaError> {
        self.save(&dirs.config)
    }
}

/// 判断当前时刻是否满足「空闲自动重启更新」条件的纯输入快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleAutoUpdateCheck {
    /// 是否处于调试构建或 `ZENPIE_NO_UPDATE=1` 豁免环境。
    pub auto_disabled: bool,
    /// 是否开启自动检查更新。
    pub auto_check: bool,
    /// 是否开启网关空闲自动重启更新。
    pub auto_apply_when_idle: bool,
    /// 进程内是否已有正在执行的更新重启流程。
    pub apply_in_progress: bool,
    /// 网关当前活跃请求数（推理、MCP、媒体流或管理写操作）。
    pub gateway_active_requests: u64,
    /// 网关连续空闲秒数。
    pub gateway_idle_secs: u64,
    /// 要求的最小连续空闲宽限秒数（通常为 [`DEFAULT_IDLE_AUTO_UPDATE_SECS`]）。
    pub grace_secs: u64,
    /// 桌面端是否存在打开的弹窗/抽屉、未保存表单或近期交互（无头模式恒为 `false`）。
    pub ui_busy: bool,
}

/// 纯函数：仅当所有安全条件全部满足时才允许触发空闲自动重启更新。
pub const fn should_auto_apply_when_idle(input: IdleAutoUpdateCheck) -> bool {
    !input.auto_disabled
        && input.auto_check
        && input.auto_apply_when_idle
        && !input.apply_in_progress
        && !input.ui_busy
        && input.gateway_active_requests == 0
        && input.gateway_idle_secs >= input.grace_secs
}

/// 计算空闲自动更新失败后的指数退避等待时长（`5m -> 15m -> 60m`）。
pub const fn auto_apply_backoff(consecutive_failures: u32) -> Duration {
    match consecutive_failures {
        0 => Duration::ZERO,
        1 => Duration::from_secs(5 * 60),
        2 => Duration::from_secs(15 * 60),
        _ => Duration::from_secs(60 * 60),
    }
}

/// 进程内空闲自动更新失败退避与熔断守卫。
#[derive(Debug, Default, Clone)]
pub struct IdleAutoUpdateGuard {
    target_version: Option<String>,
    consecutive_failures: u32,
    retry_after: Option<Instant>,
    paused_non_retryable: bool,
}

impl IdleAutoUpdateGuard {
    /// 检查当前时刻是否允许为 `version` 发起自动下载/应用尝试。
    pub fn can_attempt(&self, version: &str, now: Instant) -> bool {
        if self.paused_non_retryable {
            return false;
        }
        if self.target_version.as_deref() != Some(version) {
            return true;
        }
        if self.consecutive_failures >= MAX_AUTO_APPLY_FAILURES {
            return false;
        }
        self.retry_after.is_none_or(|at| now >= at)
    }

    /// 记录一次自动下载或重启应用失败，按错误类型更新退避窗口或立即熔断。
    pub fn record_failure(&mut self, version: &str, err: &OtaError, now: Instant) {
        if matches!(err, OtaError::TargetNotWritable(_)) {
            self.paused_non_retryable = true;
            self.target_version = Some(version.to_string());
            self.retry_after = None;
            return;
        }
        if self.target_version.as_deref() != Some(version) {
            self.target_version = Some(version.to_string());
            self.consecutive_failures = 1;
        } else {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        }
        self.retry_after = Some(now + auto_apply_backoff(self.consecutive_failures));
    }

    /// 清空全部退避与熔断状态（例如用户切换通道、重新开启偏好或手动重试更新）。
    pub fn reset(&mut self) {
        self.target_version = None;
        self.consecutive_failures = 0;
        self.retry_after = None;
        self.paused_non_retryable = false;
    }

    /// 当前目标版本连续失败次数（供测试与日志诊断）。
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// 是否因不可重试错误（如只读安装目录）进入本会话暂停状态。
    pub fn is_paused_non_retryable(&self) -> bool {
        self.paused_non_retryable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_preferences_serde_defaults_auto_apply_when_idle_true_on_legacy_json() {
        let legacy = r#"{"auto_check":true,"auto_download":false,"auto_update_plugins":false,"channel":"stable"}"#;
        let parsed: UpdatePreferences = serde_json::from_str(legacy).expect("parse legacy prefs");
        assert!(parsed.auto_check);
        assert!(!parsed.auto_download);
        assert!(
            parsed.auto_apply_when_idle,
            "missing auto_apply_when_idle in legacy update-prefs.json must default to true"
        );
        assert!(
            parsed.should_auto_download(),
            "auto_apply_when_idle=true must enable background staging even when legacy auto_download=false"
        );

        let opt_out = UpdatePreferences {
            auto_apply_when_idle: false,
            ..UpdatePreferences::default()
        };
        assert!(!opt_out.should_auto_download());
        let dir = tempfile::tempdir().expect("tempdir");
        opt_out.save(dir.path()).expect("save");
        let reloaded = UpdatePreferences::load(dir.path());
        assert_eq!(reloaded, opt_out);
    }

    #[test]
    fn should_auto_apply_when_idle_enforces_every_safety_rail() {
        let base = IdleAutoUpdateCheck {
            auto_disabled: false,
            auto_check: true,
            auto_apply_when_idle: true,
            apply_in_progress: false,
            gateway_active_requests: 0,
            gateway_idle_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
            grace_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
            ui_busy: false,
        };
        assert!(should_auto_apply_when_idle(base));
        assert!(!should_auto_apply_when_idle(IdleAutoUpdateCheck {
            auto_disabled: true,
            ..base
        }));
        assert!(!should_auto_apply_when_idle(IdleAutoUpdateCheck {
            auto_check: false,
            ..base
        }));
        assert!(!should_auto_apply_when_idle(IdleAutoUpdateCheck {
            auto_apply_when_idle: false,
            ..base
        }));
        assert!(!should_auto_apply_when_idle(IdleAutoUpdateCheck {
            apply_in_progress: true,
            ..base
        }));
        assert!(!should_auto_apply_when_idle(IdleAutoUpdateCheck {
            gateway_active_requests: 1,
            ..base
        }));
        assert!(!should_auto_apply_when_idle(IdleAutoUpdateCheck {
            gateway_idle_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS - 1,
            ..base
        }));
        assert!(!should_auto_apply_when_idle(IdleAutoUpdateCheck {
            ui_busy: true,
            ..base
        }));
    }

    #[test]
    fn idle_auto_update_guard_applies_backoff_caps_failures_resets_on_new_version_and_pauses_readonly()
     {
        let mut guard = IdleAutoUpdateGuard::default();
        let t0 = Instant::now();
        assert!(guard.can_attempt("0.0.10", t0));

        // Failure 1 -> 5m backoff.
        guard.record_failure("0.0.10", &OtaError::Http("network down".into()), t0);
        assert_eq!(guard.consecutive_failures(), 1);
        assert!(!guard.can_attempt("0.0.10", t0 + Duration::from_secs(299)));
        assert!(guard.can_attempt("0.0.10", t0 + Duration::from_secs(300)));

        // Failure 2 -> 15m backoff.
        let t1 = t0 + Duration::from_secs(300);
        guard.record_failure("0.0.10", &OtaError::Replace("busy".into()), t1);
        assert_eq!(guard.consecutive_failures(), 2);
        assert!(!guard.can_attempt("0.0.10", t1 + Duration::from_secs(899)));
        assert!(guard.can_attempt("0.0.10", t1 + Duration::from_secs(900)));

        // Failure 3 -> capped for 0.0.10, even past 60m.
        let t2 = t1 + Duration::from_secs(900);
        guard.record_failure("0.0.10", &OtaError::Replace("still busy".into()), t2);
        assert_eq!(guard.consecutive_failures(), 3);
        assert!(!guard.can_attempt("0.0.10", t2 + Duration::from_secs(7200)));

        // Newer release 0.0.11 resets the per-version cap automatically.
        assert!(guard.can_attempt("0.0.11", t2 + Duration::from_secs(1)));

        // TargetNotWritable pauses immediately across versions until explicit reset().
        guard.record_failure(
            "0.0.11",
            &OtaError::TargetNotWritable("read-only dmg".into()),
            t2,
        );
        assert!(guard.is_paused_non_retryable());
        assert!(!guard.can_attempt("0.0.11", t2 + Duration::from_secs(86_400)));
        assert!(!guard.can_attempt("0.0.12", t2 + Duration::from_secs(86_400)));

        guard.reset();
        assert!(!guard.is_paused_non_retryable());
        assert!(guard.can_attempt("0.0.12", t2));
    }
}
