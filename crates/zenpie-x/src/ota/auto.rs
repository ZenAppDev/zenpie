use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::status::save_update_json;
use super::{OtaError, UpdateChannel};
use crate::dirs::Dirs;

pub const UPDATE_PREFS_FILE: &str = "update-prefs.json";
pub const DEFAULT_IDLE_AUTO_UPDATE_SECS: u64 = 60;
pub const MAX_AUTO_APPLY_FAILURES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreferences {
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default)]
    pub auto_download: bool,
    #[serde(default = "default_true")]
    pub auto_apply_when_idle: bool,
    #[serde(default = "default_true")]
    pub auto_update_plugins: bool,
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
            auto_update_plugins: true,
            channel: UpdateChannel::Stable,
        }
    }
}

impl UpdatePreferences {
    pub const fn should_auto_download(&self) -> bool {
        self.auto_download || (self.auto_check && self.auto_apply_when_idle)
    }

    pub fn load(dir: &Path) -> Self {
        crate::load_json_or_quarantine::<Self>(&dir.join(UPDATE_PREFS_FILE)).0
    }

    pub fn load_from_dirs(dirs: &Dirs) -> Self {
        crate::load_json_or_quarantine::<Self>(&dirs.update_prefs_path()).0
    }

    pub fn save(&self, dir: &Path) -> Result<(), OtaError> {
        save_update_json(&dir.join(UPDATE_PREFS_FILE), self, true)
    }

    pub fn save_to_dirs(&self, dirs: &Dirs) -> Result<(), OtaError> {
        self.save(&dirs.config)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleAutoUpdateCheck {
    pub auto_disabled: bool,
    pub auto_check: bool,
    pub auto_apply_when_idle: bool,
    pub apply_in_progress: bool,
    pub gateway_active_requests: u64,
    pub gateway_idle_secs: u64,
    pub grace_secs: u64,
    pub ui_busy: bool,
}

pub const fn should_auto_apply_when_idle(input: IdleAutoUpdateCheck) -> bool {
    !input.auto_disabled
        && input.auto_check
        && input.auto_apply_when_idle
        && !input.apply_in_progress
        && !input.ui_busy
        && input.gateway_active_requests == 0
        && input.gateway_idle_secs >= input.grace_secs
}

pub const fn auto_apply_backoff(consecutive_failures: u32) -> Duration {
    match consecutive_failures {
        0 => Duration::ZERO,
        1 => Duration::from_secs(5 * 60),
        2 => Duration::from_secs(15 * 60),
        _ => Duration::from_secs(60 * 60),
    }
}

#[derive(Debug, Default, Clone)]
pub struct IdleAutoUpdateGuard {
    target_version: Option<String>,
    consecutive_failures: u32,
    retry_after: Option<Instant>,
    paused_non_retryable: bool,
}

impl IdleAutoUpdateGuard {
    pub fn can_attempt(&self, version: &str, now: Instant) -> bool {
        !self.paused_non_retryable
            && (self.target_version.as_deref() != Some(version)
                || (self.consecutive_failures < MAX_AUTO_APPLY_FAILURES
                    && self.retry_after.is_none_or(|at| now >= at)))
    }

    pub fn record_failure(&mut self, version: &str, err: &OtaError, now: Instant) {
        if matches!(
            err,
            OtaError::TargetNotWritable(_) | OtaError::ManagedExternally { .. }
        ) {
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

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    pub fn is_paused_non_retryable(&self) -> bool {
        self.paused_non_retryable
    }
}
