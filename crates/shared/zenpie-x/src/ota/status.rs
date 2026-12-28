use std::fs;
use std::path::{Path, PathBuf};

use deser::{Deserialize, Serialize};

use super::archive::sha256_file;
use super::auto::{MAX_AUTO_APPLY_FAILURES, auto_apply_backoff};
use super::locks::ExternalPackageManager;
use super::reconcile::{clean_legacy_staging_files, clean_staging_files};
use super::{
    AssetFamily, OtaError, PendingManifest, PreparedUpdate, ReleaseOffer, SemVer, UpdateChannel,
};

pub const OTA_STATUS_FILE: &str = "status.json";
pub const OTA_BLOCKED_FILE: &str = "blocked.json";
pub const OTA_PENDING_HEALTH_FILE: &str = "pending-health.json";
pub const STALE_DOWNLOAD_GRACE_SECS: u64 = 3 * 24 * 3600;
pub const STARTUP_HEALTH_TIMEOUT_SECS: u64 = 20;

pub(crate) fn save_update_json<T: Serialize>(
    path: &Path,
    val: &T,
    sync: bool,
) -> Result<(), OtaError> {
    crate::write_json_pretty(path, val, sync).map_err(|e| OtaError::Io(e.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[deser(tag = "kind", rename_all = "kebab-case")]
pub enum OtaPhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading {
        version: String,
        downloaded_bytes: u64,
        #[deser(default, skip_serializing_if = Option::is_none)]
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
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub notes_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OtaStatus {
    #[deser(default)]
    pub phase: OtaPhase,
    #[deser(default)]
    pub channel: UpdateChannel,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub checked_at: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub offer: Option<ReleaseOffer>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub staged_sha256: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub staged_at: Option<u64>,
    #[deser(default)]
    pub downloaded_bytes: u64,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub total_bytes: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub previous_version: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub installed_release_notes: Option<InstalledReleaseNotes>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub last_error: Option<String>,
    #[deser(default)]
    pub auto_failures: u32,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub retry_after_unix: Option<u64>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub blocked_versions: Vec<String>,
}

impl OtaStatus {
    pub fn path(data_dir: &Path, family: AssetFamily) -> PathBuf {
        family.update_dir(data_dir).join(OTA_STATUS_FILE)
    }

    pub(crate) fn load_in(update_dir: &Path) -> Self {
        let mut status: Self =
            crate::read_json_opt(&update_dir.join(OTA_STATUS_FILE)).unwrap_or_default();
        for entry in BlockedVersions::load_in(update_dir).versions {
            if !status.blocked_versions.contains(&entry.version) {
                status.blocked_versions.push(entry.version);
            }
        }
        status
    }

    pub(crate) fn save_in(&self, update_dir: &Path) -> Result<(), OtaError> {
        save_update_json(&update_dir.join(OTA_STATUS_FILE), self, false)
    }

    pub fn load(data_dir: &Path, family: AssetFamily) -> Self {
        Self::load_in(&family.update_dir(data_dir))
    }

    pub fn save(&self, data_dir: &Path, family: AssetFamily) -> Result<(), OtaError> {
        self.save_in(&family.update_dir(data_dir))
    }

    pub(crate) fn set_ready_from(&mut self, prepared: &PreparedUpdate) {
        let sha = prepared
            .manifest
            .entries
            .first()
            .map(|e| e.sha256.clone())
            .unwrap_or_default();
        self.phase = OtaPhase::Ready {
            version: prepared.version.clone(),
            sha256: sha.clone(),
        };
        self.staged_sha256 = Some(sha);
    }

    pub(crate) fn set_failed(&mut self, message: String) {
        self.last_error = Some(message.clone());
        self.phase = OtaPhase::Failed { message };
    }

    pub(crate) fn reset_staged(&mut self) {
        self.phase = OtaPhase::Idle;
        self.offer = None;
        self.staged_sha256 = None;
        self.staged_at = None;
        self.downloaded_bytes = 0;
        self.total_bytes = None;
    }

    pub(crate) fn reset_to_up_to_date(&mut self) {
        self.reset_staged();
        self.phase = OtaPhase::UpToDate;
        self.last_error = None;
        self.auto_failures = 0;
        self.retry_after_unix = None;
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
    #[deser(default)]
    pub versions: Vec<BlockedVersionEntry>,
}

impl BlockedVersions {
    pub fn path(data_dir: &Path, family: AssetFamily) -> PathBuf {
        family.update_dir(data_dir).join(OTA_BLOCKED_FILE)
    }

    pub(crate) fn load_in(update_dir: &Path) -> Self {
        crate::read_json_opt(&update_dir.join(OTA_BLOCKED_FILE)).unwrap_or_default()
    }

    pub(crate) fn save_in(&self, update_dir: &Path) -> Result<(), OtaError> {
        save_update_json(&update_dir.join(OTA_BLOCKED_FILE), self, true)
    }

    pub(crate) fn is_blocked_in(update_dir: &Path, version: &str) -> bool {
        Self::load_in(update_dir)
            .versions
            .iter()
            .any(|e| e.version == version)
    }

    pub(crate) fn block_in(update_dir: &Path, version: &str, reason: &str) {
        let mut blocked = Self::load_in(update_dir);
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
        let _ = blocked.save_in(update_dir);
        let mut status = OtaStatus::load_in(update_dir);
        if !status.blocked_versions.iter().any(|v| v == version) {
            status.blocked_versions.push(version.to_string());
        }
        status.set_failed(reason.to_string());
        let _ = status.save_in(update_dir);
    }

    pub(crate) fn unblock_in(update_dir: &Path, version: &str) {
        let mut blocked = Self::load_in(update_dir);
        let before = blocked.versions.len();
        blocked.versions.retain(|v| v.version != version);
        if blocked.versions.len() != before {
            let _ = blocked.save_in(update_dir);
        }
        let mut status = OtaStatus::load_in(update_dir);
        let s_before = status.blocked_versions.len();
        status.blocked_versions.retain(|v| v != version);
        if status.blocked_versions.len() != s_before {
            let _ = status.save_in(update_dir);
        }
    }

    pub fn load(data_dir: &Path, family: AssetFamily) -> Self {
        Self::load_in(&family.update_dir(data_dir))
    }

    pub fn save(&self, data_dir: &Path, family: AssetFamily) -> Result<(), OtaError> {
        self.save_in(&family.update_dir(data_dir))
    }

    pub fn is_blocked(data_dir: &Path, family: AssetFamily, version: &str) -> bool {
        Self::is_blocked_in(&family.update_dir(data_dir), version)
    }

    pub fn unblock(data_dir: &Path, family: AssetFamily, version: &str) {
        Self::unblock_in(&family.update_dir(data_dir), version);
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
    pub fn path(data_dir: &Path, family: AssetFamily) -> PathBuf {
        family.update_dir(data_dir).join(OTA_PENDING_HEALTH_FILE)
    }

    pub(crate) fn path_in(update_dir: &Path) -> PathBuf {
        update_dir.join(OTA_PENDING_HEALTH_FILE)
    }

    pub(crate) fn write_in(&self, update_dir: &Path) -> Result<(), OtaError> {
        save_update_json(&Self::path_in(update_dir), self, true)
    }

    pub(crate) fn load_in(update_dir: &Path) -> Option<Self> {
        crate::read_json_opt(&Self::path_in(update_dir))
    }

    pub(crate) fn confirm_healthy_in(update_dir: &Path, current_version: &str) -> Option<String> {
        let pending = Self::load_in(update_dir).filter(|p| p.target_version == current_version)?;
        let _ = crate::remove_if_exists(&Self::path_in(update_dir));
        let mut status = OtaStatus::load_in(update_dir);
        status.previous_version = Some(pending.previous_version.clone());
        status.reset_to_up_to_date();
        let _ = status.save_in(update_dir);
        Some(pending.previous_version)
    }

    pub fn write(&self, data_dir: &Path, family: AssetFamily) -> Result<(), OtaError> {
        self.write_in(&family.update_dir(data_dir))
    }

    pub fn load(data_dir: &Path, family: AssetFamily) -> Option<Self> {
        Self::load_in(&family.update_dir(data_dir))
    }

    pub fn confirm_legacy_healthy(
        data_dir: &Path,
        family: AssetFamily,
        current_version: &str,
    ) -> Option<String> {
        let legacy_dir = data_dir.join("update");
        let pending = Self::load_in(&legacy_dir).filter(|p| p.target_version == current_version)?;
        let _ = crate::remove_if_exists(&Self::path_in(&legacy_dir));
        clean_legacy_staging_files(&legacy_dir);
        let update_dir = family.update_dir(data_dir);
        let mut status = OtaStatus::load_in(&update_dir);
        status.previous_version = Some(pending.previous_version.clone());
        status.reset_to_up_to_date();
        let _ = status.save_in(&update_dir);
        Some(pending.previous_version)
    }

    pub fn confirm_healthy(
        data_dir: &Path,
        family: AssetFamily,
        current_version: &str,
    ) -> Option<String> {
        Self::confirm_healthy_in(&family.update_dir(data_dir), current_version)
            .or_else(|| Self::confirm_legacy_healthy(data_dir, family, current_version))
    }
}

#[derive(Debug)]
pub struct OtaMachine;

impl OtaMachine {
    pub fn normalize_exe_path(path: &Path) -> String {
        let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let raw = crate::strip_verbatim_prefix(&resolved);
        let raw = raw.to_string_lossy();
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
        family: AssetFamily,
        current_version: &str,
        current_exe: &Path,
        channel: UpdateChannel,
    ) -> Option<PreparedUpdate> {
        let update_dir = family.update_dir(data_dir);
        let manifest_path = update_dir.join("manifest.json");
        let manifest: PendingManifest = crate::read_json_opt(&manifest_path)?;
        let (cur, target) = (
            SemVer::parse(current_version)?,
            SemVer::parse(&manifest.version)?,
        );
        if manifest.family != family
            || target <= cur
            || manifest.entries.is_empty()
            || (target.is_prerelease() && !channel.allows_prereleases())
            || BlockedVersions::is_blocked_in(&update_dir, &manifest.version)
            || !Self::target_matches_exe(&manifest.entries.first()?.target_path, current_exe)
        {
            return None;
        }
        if let Some(bundle) = manifest.app_bundle.as_ref()
            && !update_dir.join(&bundle.pending_dir).is_dir()
        {
            return None;
        }
        if manifest.entries.iter().any(|e| {
            let p = update_dir.join(&e.pending_file);
            !p.is_file() || sha256_file(&p).ok().as_deref() != Some(&e.sha256)
        }) {
            return None;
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
        let urgent = offer
            .release_notes
            .as_deref()
            .is_some_and(|n| n.to_ascii_lowercase().contains("[urgent]"));
        !urgent
            && staged_at.is_some_and(|at| now_unix.saturating_sub(at) < STALE_DOWNLOAD_GRACE_SECS)
    }

    pub fn can_auto_attempt(status: &OtaStatus, version: &str, now_unix: u64) -> bool {
        !status.blocked_versions.iter().any(|v| v == version)
            && status.auto_failures < MAX_AUTO_APPLY_FAILURES
            && status.retry_after_unix.is_none_or(|t| now_unix >= t)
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
        status.retry_after_unix =
            Some(now_unix.saturating_add(auto_apply_backoff(status.auto_failures).as_secs()));
    }

    pub fn apply_channel_switch(
        data_dir: &Path,
        family: AssetFamily,
        status: &mut OtaStatus,
        next_channel: UpdateChannel,
    ) -> bool {
        if status.channel == next_channel {
            return false;
        }
        status.channel = next_channel;
        let update_dir = family.update_dir(data_dir);
        if !next_channel.allows_prereleases() {
            let staged_pre =
                crate::read_json_opt::<PendingManifest>(&update_dir.join("manifest.json"))
                    .and_then(|m| SemVer::parse(&m.version))
                    .is_some_and(|v| v.is_prerelease());
            if staged_pre {
                clean_staging_files(&update_dir);
            }
            let phase_pre = match &status.phase {
                OtaPhase::Ready { version, .. }
                | OtaPhase::Downloading { version, .. }
                | OtaPhase::Applying { version } => {
                    SemVer::parse(version).is_some_and(|v| v.is_prerelease())
                }
                OtaPhase::Available => status.offer.as_ref().is_some_and(|o| o.is_prerelease),
                _ => false,
            };
            if staged_pre || phase_pre {
                status.reset_staged();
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
        let _ = status.save_in(&update_dir);
        true
    }
}
