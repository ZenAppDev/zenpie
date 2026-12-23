use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::archive::sha256_file;
use super::auto::{MAX_AUTO_APPLY_FAILURES, auto_apply_backoff};
use super::locks::ExternalPackageManager;
use super::reconcile::clean_staging_files;
use super::{OtaError, PendingManifest, PreparedUpdate, ReleaseOffer, SemVer, UpdateChannel};

pub const OTA_STATUS_FILE: &str = "status.json";
pub const OTA_BLOCKED_FILE: &str = "blocked.json";
pub const OTA_PENDING_HEALTH_FILE: &str = "pending-health.json";
pub const STALE_DOWNLOAD_GRACE_SECS: u64 = 3 * 24 * 3600;
pub const STARTUP_HEALTH_TIMEOUT_SECS: u64 = 20;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum OtaPhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading {
        version: String,
        downloaded_bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_bytes: Option<u64>,
    },
    Ready {
        version: String,
        sha256: String,
    },
    Applying {
        version: String,
    },
    ManagedExternally {
        manager: ExternalPackageManager,
    },
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledReleaseNotes {
    pub version: String,
    pub release_notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaStatus {
    #[serde(default)]
    pub phase: OtaPhase,
    #[serde(default)]
    pub channel: UpdateChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<ReleaseOffer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_at: Option<u64>,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_release_notes: Option<InstalledReleaseNotes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub auto_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_versions: Vec<String>,
}

impl OtaStatus {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("update").join(OTA_STATUS_FILE)
    }

    pub fn load(data_dir: &Path) -> Self {
        let path = Self::path(data_dir);
        let mut status = fs::read(&path)
            .ok()
            .and_then(|raw| crate::json::from_slice::<Self>(&raw).ok())
            .unwrap_or_default();
        let blocked = BlockedVersions::load(data_dir);
        for entry in blocked.versions {
            if !status.blocked_versions.contains(&entry.version) {
                status.blocked_versions.push(entry.version);
            }
        }
        status
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), OtaError> {
        let path = Self::path(data_dir);
        let bytes = crate::json::to_vec_pretty(self).map_err(|e| OtaError::Io(e.to_string()))?;
        crate::atomic_write_nosync(&path, &bytes).map_err(|e| OtaError::Io(e.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedVersionEntry {
    pub version: String,
    pub reason: String,
    pub blocked_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BlockedVersions {
    #[serde(default)]
    pub versions: Vec<BlockedVersionEntry>,
}

impl BlockedVersions {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("update").join(OTA_BLOCKED_FILE)
    }

    pub fn load(data_dir: &Path) -> Self {
        let path = Self::path(data_dir);
        fs::read(&path)
            .ok()
            .and_then(|raw| crate::json::from_slice::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), OtaError> {
        let path = Self::path(data_dir);
        let bytes = crate::json::to_vec_pretty(self).map_err(|e| OtaError::Io(e.to_string()))?;
        crate::atomic_write(&path, &bytes).map_err(|e| OtaError::Io(e.to_string()))
    }

    pub fn is_blocked(data_dir: &Path, version: &str) -> bool {
        Self::load(data_dir)
            .versions
            .iter()
            .any(|entry| entry.version == version)
    }

    pub fn block(data_dir: &Path, version: &str, reason: &str) {
        let mut blocked = Self::load(data_dir);
        let now = crate::now_unix_secs();
        if let Some(existing) = blocked.versions.iter_mut().find(|v| v.version == version) {
            existing.reason = reason.to_string();
            existing.blocked_at = now;
        } else {
            blocked.versions.push(BlockedVersionEntry {
                version: version.to_string(),
                reason: reason.to_string(),
                blocked_at: now,
            });
        }
        let _ = blocked.save(data_dir);
        let mut status = OtaStatus::load(data_dir);
        if !status.blocked_versions.iter().any(|v| v == version) {
            status.blocked_versions.push(version.to_string());
        }
        status.last_error = Some(reason.to_string());
        status.phase = OtaPhase::Failed {
            message: reason.to_string(),
        };
        let _ = status.save(data_dir);
    }

    pub fn unblock(data_dir: &Path, version: &str) {
        let mut blocked = Self::load(data_dir);
        let before = blocked.versions.len();
        blocked.versions.retain(|v| v.version != version);
        if blocked.versions.len() != before {
            let _ = blocked.save(data_dir);
        }
        let mut status = OtaStatus::load(data_dir);
        let s_before = status.blocked_versions.len();
        status.blocked_versions.retain(|v| v != version);
        if status.blocked_versions.len() != s_before {
            let _ = status.save(data_dir);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingHealth {
    pub target_version: String,
    pub previous_version: String,
    pub target_exe: PathBuf,
    pub created_at: u64,
}

impl PendingHealth {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("update").join(OTA_PENDING_HEALTH_FILE)
    }

    pub fn write(&self, data_dir: &Path) -> Result<(), OtaError> {
        let bytes = crate::json::to_vec_pretty(self).map_err(|e| OtaError::Io(e.to_string()))?;
        crate::atomic_write(&Self::path(data_dir), &bytes).map_err(|e| OtaError::Io(e.to_string()))
    }

    pub fn load(data_dir: &Path) -> Option<Self> {
        let raw = fs::read(Self::path(data_dir)).ok()?;
        crate::json::from_slice(&raw).ok()
    }

    pub fn confirm_healthy(data_dir: &Path, current_version: &str) -> Option<String> {
        let pending = Self::load(data_dir)?;
        if pending.target_version != current_version {
            return None;
        }
        let _ = crate::remove_if_exists(&Self::path(data_dir));
        let mut status = OtaStatus::load(data_dir);
        status.previous_version = Some(pending.previous_version.clone());
        status.phase = OtaPhase::UpToDate;
        status.offer = None;
        status.staged_sha256 = None;
        status.staged_at = None;
        status.downloaded_bytes = 0;
        status.total_bytes = None;
        status.last_error = None;
        status.auto_failures = 0;
        status.retry_after_unix = None;
        let _ = status.save(data_dir);
        Some(pending.previous_version)
    }
}

#[derive(Debug)]
pub struct OtaMachine;

impl OtaMachine {
    pub fn normalize_exe_path(path: &Path) -> String {
        let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let simplified = crate::strip_verbatim_prefix(&resolved);
        let raw = simplified.to_string_lossy();
        if cfg!(windows) {
            raw.replace('/', "\\").to_ascii_lowercase()
        } else {
            raw.into_owned()
        }
    }

    pub fn target_matches_exe(target_path: &Path, current_exe: &Path) -> bool {
        Self::normalize_exe_path(target_path) == Self::normalize_exe_path(current_exe)
    }

    pub fn verify_staged_manifest(
        data_dir: &Path,
        current_version: &str,
        current_exe: &Path,
        channel: UpdateChannel,
    ) -> Option<PreparedUpdate> {
        let update_dir = data_dir.join("update");
        let manifest_path = update_dir.join("manifest.json");
        let raw = fs::read(&manifest_path).ok()?;
        let manifest: PendingManifest = crate::json::from_slice(&raw).ok()?;
        let cur = SemVer::parse(current_version)?;
        let target = SemVer::parse(&manifest.version)?;
        if target <= cur || manifest.entries.is_empty() {
            return None;
        }
        if target.is_prerelease() && !channel.allows_prereleases() {
            return None;
        }
        if BlockedVersions::is_blocked(data_dir, &manifest.version) {
            return None;
        }
        let primary = manifest.entries.first()?;
        if !Self::target_matches_exe(&primary.target_path, current_exe) {
            return None;
        }
        for entry in &manifest.entries {
            let pending = update_dir.join(&entry.pending_file);
            if !pending.is_file() {
                return None;
            }
            let actual = sha256_file(&pending).ok()?;
            if actual != entry.sha256 {
                return None;
            }
        }
        Some(PreparedUpdate {
            version: manifest.version.clone(),
            manifest_path,
            manifest,
        })
    }

    pub fn should_skip_download_for_fresh_staged(
        staged: &PreparedUpdate,
        staged_at: Option<u64>,
        offer: &ReleaseOffer,
        now_unix: u64,
        manual: bool,
    ) -> bool {
        if manual {
            return false;
        }
        if staged.version == offer.version {
            return true;
        }
        let is_urgent = offer
            .release_notes
            .as_deref()
            .is_some_and(|notes| notes.to_ascii_lowercase().contains("[urgent]"));
        if is_urgent {
            return false;
        }
        staged_at.is_some_and(|at| now_unix.saturating_sub(at) < STALE_DOWNLOAD_GRACE_SECS)
    }

    pub fn can_auto_attempt(status: &OtaStatus, version: &str, now_unix: u64) -> bool {
        if status.blocked_versions.iter().any(|v| v == version) {
            return false;
        }
        if status.auto_failures >= MAX_AUTO_APPLY_FAILURES {
            return false;
        }
        status.retry_after_unix.is_none_or(|t| now_unix >= t)
    }

    pub fn next_idle_wait_secs(active_requests: u64, idle_secs: u64, grace_secs: u64) -> u64 {
        if active_requests > 0 {
            grace_secs
        } else if idle_secs < grace_secs {
            grace_secs.saturating_sub(idle_secs).max(1)
        } else {
            0
        }
    }

    pub fn record_auto_failure(status: &mut OtaStatus, err: &OtaError, now_unix: u64) {
        status.last_error = Some(err.to_string());
        if matches!(
            err,
            OtaError::TargetNotWritable(_) | OtaError::ManagedExternally { .. }
        ) {
            status.auto_failures = MAX_AUTO_APPLY_FAILURES;
            status.retry_after_unix = None;
            return;
        }
        status.auto_failures = status.auto_failures.saturating_add(1);
        let delay = auto_apply_backoff(status.auto_failures).as_secs();
        status.retry_after_unix = Some(now_unix.saturating_add(delay));
    }

    pub fn apply_channel_switch(
        data_dir: &Path,
        status: &mut OtaStatus,
        next_channel: UpdateChannel,
    ) -> bool {
        let changed = status.channel != next_channel;
        if !changed {
            return false;
        }
        status.channel = next_channel;
        if !next_channel.allows_prereleases() {
            let update_dir = data_dir.join("update");
            let manifest_path = update_dir.join("manifest.json");
            let staged_is_prerelease = fs::read(&manifest_path)
                .ok()
                .and_then(|raw| crate::json::from_slice::<PendingManifest>(&raw).ok())
                .and_then(|m| SemVer::parse(&m.version))
                .is_some_and(|v| v.is_prerelease());
            if staged_is_prerelease {
                clean_staging_files(&update_dir);
            }
            let phase_is_prerelease = match &status.phase {
                OtaPhase::Ready { version, .. }
                | OtaPhase::Downloading { version, .. }
                | OtaPhase::Applying { version } => {
                    SemVer::parse(version).is_some_and(|v| v.is_prerelease())
                }
                OtaPhase::Available => status.offer.as_ref().is_some_and(|o| o.is_prerelease),
                _ => false,
            };
            if staged_is_prerelease || phase_is_prerelease {
                status.phase = OtaPhase::Idle;
                status.offer = None;
                status.staged_sha256 = None;
                status.staged_at = None;
                status.downloaded_bytes = 0;
                status.total_bytes = None;
            }
        }
        if matches!(
            status.phase,
            OtaPhase::Available | OtaPhase::UpToDate | OtaPhase::Failed { .. }
        ) {
            status.phase = OtaPhase::Idle;
            status.offer = None;
            status.last_error = None;
        }
        status.auto_failures = 0;
        status.retry_after_unix = None;
        let _ = status.save(data_dir);
        true
    }
}
