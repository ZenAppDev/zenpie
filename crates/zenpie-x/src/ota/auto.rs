use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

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
        let (prefs, _) = crate::load_json_or_quarantine::<Self>(&dir.join(UPDATE_PREFS_FILE));
        prefs
    }

    pub fn load_from_dirs(dirs: &Dirs) -> Self {
        let (prefs, _) = crate::load_json_or_quarantine::<Self>(&dirs.update_prefs_path());
        prefs
    }

    pub fn save(&self, dir: &Path) -> Result<(), OtaError> {
        let bytes = crate::json::to_vec_pretty(self).map_err(|e| OtaError::Io(e.to_string()))?;
        crate::atomic_write(&dir.join(UPDATE_PREFS_FILE), &bytes)
            .map_err(|e| OtaError::Io(e.to_string()))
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
        self.target_version = None;
        self.consecutive_failures = 0;
        self.retry_after = None;
        self.paused_non_retryable = false;
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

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
        let parsed: UpdatePreferences = crate::json::from_str(legacy).expect("parse legacy prefs");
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
    fn update_preferences_update_plugins_unless_the_user_turned_it_off() {
        assert!(UpdatePreferences::default().auto_update_plugins);
        let without_field: UpdatePreferences = crate::json::from_str(
            r#"{"auto_check":true,"auto_download":false,"channel":"stable"}"#,
        )
        .expect("parse prefs without auto_update_plugins");
        assert!(
            without_field.auto_update_plugins,
            "auto_update_plugins missing from update-prefs.json must default to true"
        );
        let opted_out: UpdatePreferences = crate::json::from_str(
            r#"{"auto_check":true,"auto_download":false,"auto_update_plugins":false,"channel":"stable"}"#,
        )
        .expect("parse prefs with auto_update_plugins off");
        assert!(!opted_out.auto_update_plugins);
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

        guard.record_failure("0.0.10", &OtaError::Http("network down".into()), t0);
        assert_eq!(guard.consecutive_failures(), 1);
        assert!(!guard.can_attempt("0.0.10", t0 + Duration::from_secs(299)));
        assert!(guard.can_attempt("0.0.10", t0 + Duration::from_secs(300)));

        let t1 = t0 + Duration::from_secs(300);
        guard.record_failure("0.0.10", &OtaError::Replace("busy".into()), t1);
        assert_eq!(guard.consecutive_failures(), 2);
        assert!(!guard.can_attempt("0.0.10", t1 + Duration::from_secs(899)));
        assert!(guard.can_attempt("0.0.10", t1 + Duration::from_secs(900)));

        let t2 = t1 + Duration::from_secs(900);
        guard.record_failure("0.0.10", &OtaError::Replace("still busy".into()), t2);
        assert_eq!(guard.consecutive_failures(), 3);
        assert!(!guard.can_attempt("0.0.10", t2 + Duration::from_secs(7200)));

        assert!(guard.can_attempt("0.0.11", t2 + Duration::from_secs(1)));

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
