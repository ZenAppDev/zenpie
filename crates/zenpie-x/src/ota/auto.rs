use std::path::Path;
use std::time::Duration;

use deser::{Deserialize, Serialize};

use super::status::save_update_json;
use super::{OtaError, UpdateChannel};
use crate::dirs::Dirs;

pub const UPDATE_PREFS_FILE: &str = "update-prefs.json";
pub const DEFAULT_IDLE_AUTO_UPDATE_SECS: u64 = 60;
pub const MAX_AUTO_APPLY_FAILURES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreferences {
    #[deser(default = default_true())]
    pub auto_check: bool,
    #[deser(default = default_true())]
    pub auto_download: bool,
    #[deser(default = default_true())]
    pub auto_apply_when_idle: bool,
    #[deser(default = default_true())]
    pub auto_update_plugins: bool,
    #[deser(default = default_true())]
    pub auto_update_skills: bool,
    #[deser(default)]
    pub channel: UpdateChannel,
}

fn default_true() -> bool {
    true
}

impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: true,
            auto_apply_when_idle: true,
            auto_update_plugins: true,
            auto_update_skills: true,
            channel: UpdateChannel::Stable,
        }
    }
}

impl UpdatePreferences {
    pub const fn should_auto_download(&self) -> bool {
        self.auto_download || self.auto_apply_when_idle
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
    pub auto_apply_when_idle: bool,
    pub apply_in_progress: bool,
    pub gateway_active_requests: u64,
    pub gateway_idle_secs: u64,
    pub grace_secs: u64,
    pub ui_busy: bool,
}

pub const fn should_auto_apply_when_idle(input: IdleAutoUpdateCheck) -> bool {
    !input.auto_disabled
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
