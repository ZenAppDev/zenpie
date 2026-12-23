use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use super::archive::sha256_file;
use super::locks::{OtaLock, OtaLockKind};
use super::replace::{is_pid_alive, lock_path_for, remove_file_brief_retry};
use super::status::{
    BlockedVersions, InstalledReleaseNotes, OTA_BLOCKED_FILE, OTA_STATUS_FILE, OtaPhase, OtaStatus,
    PendingHealth,
};
use super::{MAX_PENDING_ATTEMPTS, OtaError, PendingManifest, PendingUpdate, SemVer};

pub fn reconcile_pending_update<F>(
    data_dir: &Path,
    current_version: &str,
    arm_fn: F,
) -> PendingUpdate
where
    F: FnOnce(&Path, &PendingManifest) -> Result<(), OtaError>,
{
    let confirmed_prev = PendingHealth::confirm_healthy(data_dir, current_version);

    let update_dir = data_dir.join("update");
    if !update_dir.is_dir() {
        return PendingUpdate::None;
    }
    let Some(_stage_lock) = OtaLock::try_acquire(&update_dir, OtaLockKind::Stage) else {
        return PendingUpdate::None;
    };
    let Some(_apply_lock) = OtaLock::try_acquire(&update_dir, OtaLockKind::Apply) else {
        return PendingUpdate::None;
    };

    let manifest_path = update_dir.join("manifest.json");
    let Ok(raw) = fs::read(&manifest_path) else {
        clean_staging_files(&update_dir);
        return confirmed_prev
            .map(|_| PendingUpdate::Applied(current_version.to_string()))
            .unwrap_or(PendingUpdate::None);
    };
    let Ok(manifest) = crate::json::from_slice::<PendingManifest>(&raw) else {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    };
    let (Some(cur), Some(target)) = (
        SemVer::parse(current_version),
        SemVer::parse(&manifest.version),
    ) else {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    };
    if target == cur {
        let mut status = OtaStatus::load(data_dir);
        if status.previous_version.is_none() {
            status.previous_version = confirmed_prev;
        }
        let matching_offer = status
            .offer
            .as_ref()
            .filter(|o| o.version == manifest.version);
        let notes = manifest
            .release_notes
            .clone()
            .or_else(|| matching_offer.and_then(|o| o.release_notes.clone()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(release_notes) = notes {
            let notes_url = manifest
                .notes_url
                .clone()
                .or_else(|| matching_offer.and_then(|o| o.notes_url.clone()));
            status.installed_release_notes = Some(InstalledReleaseNotes {
                version: manifest.version.clone(),
                release_notes,
                notes_url,
            });
        }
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
        clean_staging_files(&update_dir);
        return PendingUpdate::Applied(manifest.version);
    }
    if target < cur || manifest.entries.is_empty() {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    }
    if BlockedVersions::is_blocked(data_dir, &manifest.version) {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    }

    let attempts_path = update_dir.join("attempts");
    let attempts = fs::read_to_string(&attempts_path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if attempts >= MAX_PENDING_ATTEMPTS {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    }

    for entry in &manifest.entries {
        let pending = update_dir.join(&entry.pending_file);
        match sha256_file(&pending) {
            Ok(actual) if actual == entry.sha256 => {}
            _ => {
                clean_staging_files(&update_dir);
                return PendingUpdate::None;
            }
        }
    }

    let next = attempts.saturating_add(1).to_string();
    if crate::atomic_write(&attempts_path, next.as_bytes()).is_err() {
        return PendingUpdate::None;
    }

    if arm_fn(&manifest_path, &manifest).is_ok() {
        PendingUpdate::Armed(manifest.version)
    } else {
        PendingUpdate::None
    }
}

fn is_preserved_update_file(name: &str) -> bool {
    name == OTA_STATUS_FILE
        || name == OTA_BLOCKED_FILE
        || name == OtaLockKind::Stage.file_name()
        || name == OtaLockKind::Apply.file_name()
        || name == OtaLockKind::Owner.file_name()
}

pub fn clean_staging_files(update_dir: &Path) {
    let Ok(rd) = fs::read_dir(update_dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();
        if is_preserved_update_file(&name) {
            continue;
        }
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else if name.starts_with("zenpie-update-helper-") {
            remove_file_brief_retry(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn cleanup_stale_stages(temp_dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let my_pid = std::process::id();
    let mut removed = 0;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let Some(rest) = s.strip_prefix("zenpie-update-") else {
            continue;
        };
        let Some(pid_str) = rest.split('-').next() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == my_pid || is_pid_alive(pid) {
            continue;
        }
        let path = entry.path();
        let ok = if path.is_dir() {
            fs::remove_dir_all(&path).is_ok()
        } else {
            fs::remove_file(&path).is_ok()
        };
        if ok {
            removed += 1;
        }
    }
    removed
}

pub fn cleanup_previous_binaries(data_dir: &Path, targets: &[PathBuf]) {
    let Some(first) = targets.first() else {
        return;
    };
    if crate::suffixed(first, ".zenpie-update-lock.d").is_dir() {
        return;
    }
    let update_dir = data_dir.join("update");
    if OtaLock::is_locked(&update_dir, OtaLockKind::Apply) {
        return;
    }
    let lock_path = lock_path_for(first);
    let _guard = if lock_path.exists() {
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&lock_path) else {
            return;
        };
        if file.try_lock().is_err() {
            return;
        }
        Some(file)
    } else {
        None
    };

    for target in targets {
        let mut prev_os = target.as_os_str().to_os_string();
        prev_os.push(".zenpie-previous");
        remove_file_brief_retry(&PathBuf::from(prev_os));

        let mut inc_os = target.as_os_str().to_os_string();
        inc_os.push(".zenpie-incoming");
        remove_file_brief_retry(&PathBuf::from(inc_os));

        if let (Some(parent), Some(base_name)) =
            (target.parent(), target.file_name().and_then(|n| n.to_str()))
            && let Ok(rd) = fs::read_dir(parent)
        {
            let prefix = format!("{base_name}.zenpie-previous.");
            for entry in rd.flatten() {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.starts_with(&prefix))
                {
                    remove_file_brief_retry(&entry.path());
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir(&update_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if s.starts_with("zenpie-update-helper-") {
                remove_file_brief_retry(&entry.path());
            }
        }
    }
}
