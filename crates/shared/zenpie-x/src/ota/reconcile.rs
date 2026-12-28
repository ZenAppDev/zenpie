use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use super::archive::sha256_file;
use super::locks::{OtaLock, UPDATE_LOCK_FILE};
use super::replace::{hidden_sibling, is_pid_alive, lock_path_for, remove_file_brief_retry};
use super::status::{
    BlockedVersions, InstalledReleaseNotes, OTA_BLOCKED_FILE, OTA_STATUS_FILE, OtaStatus,
    PendingHealth,
};
use super::{
    AssetFamily, MAX_PENDING_ATTEMPTS, OtaError, PendingManifest, PendingUpdate, SemVer,
    macos_app_bundle_root,
};

pub fn reconcile_pending_update<F>(
    data_dir: &Path,
    family: AssetFamily,
    current_version: &str,
    arm_fn: F,
) -> PendingUpdate
where
    F: FnOnce(&Path, &PendingManifest) -> Result<(), OtaError>,
{
    let mut arm_opt = Some(arm_fn);
    reconcile_pending_update_dyn(data_dir, family, current_version, &mut |path, manifest| {
        arm_opt
            .take()
            .ok_or_else(|| OtaError::Replace("重复触发更新".into()))?(path, manifest)
    })
}

#[inline(never)]
fn reconcile_pending_update_dyn(
    data_dir: &Path,
    family: AssetFamily,
    current_version: &str,
    arm_fn: &mut dyn FnMut(&Path, &PendingManifest) -> Result<(), OtaError>,
) -> PendingUpdate {
    let update_dir = family.update_dir(data_dir);
    if !update_dir.is_dir() {
        let confirmed = PendingHealth::confirm_healthy_in(&update_dir, current_version)
            .or_else(|| PendingHealth::confirm_legacy_healthy(data_dir, family, current_version));
        return if confirmed.is_some() {
            PendingUpdate::Applied(current_version.to_string())
        } else {
            PendingUpdate::None
        };
    }
    let Some(_lock) = OtaLock::try_acquire(&update_dir) else {
        return PendingUpdate::None;
    };
    let manifest_path = update_dir.join("manifest.json");
    let manifest_opt = crate::read_json_opt::<PendingManifest>(&manifest_path);
    let confirmed_prev = PendingHealth::confirm_healthy_in(&update_dir, current_version)
        .or_else(|| PendingHealth::confirm_legacy_healthy(data_dir, family, current_version));
    let Some(manifest) = manifest_opt else {
        let existed = manifest_path.exists();
        clean_staging_files(&update_dir);
        return if !existed && confirmed_prev.is_some() {
            PendingUpdate::Applied(current_version.to_string())
        } else {
            PendingUpdate::None
        };
    };
    if manifest.family != family {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    }
    let (Some(cur), Some(target)) = (
        SemVer::parse(current_version),
        SemVer::parse(&manifest.version),
    ) else {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    };
    if target == cur {
        let mut status = OtaStatus::load_in(&update_dir);
        if status.previous_version.is_none() {
            status.previous_version = confirmed_prev;
        }
        let matching_offer = status
            .offer
            .as_ref()
            .filter(|o| o.version == manifest.version);
        if let Some(release_notes) = manifest
            .release_notes
            .clone()
            .or_else(|| matching_offer.and_then(|o| o.release_notes.clone()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            status.installed_release_notes = Some(InstalledReleaseNotes {
                version: manifest.version.clone(),
                release_notes,
                notes_url: manifest
                    .notes_url
                    .clone()
                    .or_else(|| matching_offer.and_then(|o| o.notes_url.clone())),
            });
        }
        status.reset_to_up_to_date();
        let _ = status.save_in(&update_dir);
        clean_staging_files(&update_dir);
        return PendingUpdate::Applied(manifest.version);
    }
    if target < cur
        || manifest.entries.is_empty()
        || BlockedVersions::is_blocked_in(&update_dir, &manifest.version)
    {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    }
    let attempts_path = update_dir.join("attempts");
    let attempts = fs::read_to_string(&attempts_path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if attempts >= MAX_PENDING_ATTEMPTS
        || manifest.entries.iter().any(|e| {
            sha256_file(&update_dir.join(&e.pending_file))
                .ok()
                .as_deref()
                != Some(&e.sha256)
        })
    {
        clean_staging_files(&update_dir);
        return PendingUpdate::None;
    }
    if crate::atomic_write(
        &attempts_path,
        attempts.saturating_add(1).to_string().as_bytes(),
    )
    .is_err()
    {
        return PendingUpdate::None;
    }
    if arm_fn(&manifest_path, &manifest).is_ok() {
        PendingUpdate::Armed(manifest.version)
    } else {
        PendingUpdate::None
    }
}

fn is_preserved_update_file(name: &str) -> bool {
    name == OTA_STATUS_FILE || name == OTA_BLOCKED_FILE || name == UPDATE_LOCK_FILE
}

fn is_legacy_staging_entry(name: &str) -> bool {
    name == "manifest.json"
        || name == "attempts"
        || name == "last-apply-error.txt"
        || name == "ZenPie.app.pending"
        || name == "ZenPie.app.moving"
        || name.ends_with(".pending")
        || name.ends_with(".moving")
        || name.starts_with("zenpie-update-helper-")
}

pub(crate) fn clean_legacy_staging_files(legacy_dir: &Path) {
    for entry in fs::read_dir(legacy_dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_legacy_staging_entry(&name) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else if name.starts_with("zenpie-update-helper-") {
            remove_file_brief_retry(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn clean_staging_files(update_dir: &Path) {
    for entry in fs::read_dir(update_dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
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
    let my_pid = std::process::id();
    let mut removed = 0;
    for entry in fs::read_dir(temp_dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|s| {
                s.strip_prefix("zenpie-update-")
                    .or_else(|| s.strip_prefix("zenpie-install-"))
            })
            .and_then(|s| s.split('-').next())
            .and_then(|s| s.parse::<u32>().ok())
        else {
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

pub fn cleanup_previous_binaries(data_dir: &Path, family: AssetFamily, targets: &[PathBuf]) {
    let Some(first) = targets.first() else {
        return;
    };
    let update_dir = family.update_dir(data_dir);
    if OtaLock::is_locked(&update_dir) {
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
        remove_file_brief_retry(&crate::suffixed(target, ".zenpie-previous"));
        remove_file_brief_retry(&crate::suffixed(target, ".zenpie-incoming"));
        if family.supports_macos_dmg()
            && let Some(bundle) = macos_app_bundle_root(target)
        {
            let _ = fs::remove_dir_all(hidden_sibling(&bundle, ".zenpie-previous"));
            let _ = fs::remove_dir_all(hidden_sibling(&bundle, ".zenpie-incoming"));
        }
        if let (Some(parent), Some(base_name)) =
            (target.parent(), target.file_name().and_then(|n| n.to_str()))
        {
            let prefix = format!("{base_name}.zenpie-previous.");
            for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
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
    for dir in [&update_dir, &data_dir.join("update")] {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|s| s.starts_with("zenpie-update-helper-"))
            {
                remove_file_brief_retry(&entry.path());
            }
        }
    }
}

pub fn sync_windows_uninstall_version(family: AssetFamily, current_exe: &Path, version: &str) {
    if family != AssetFamily::Gui {
        return;
    }
    #[cfg(windows)]
    {
        const UNINSTALL_SUBKEY: &str =
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenPie";
        let Some(exe_dir) = current_exe.parent() else {
            return;
        };
        let Ok(Some(install_loc)) =
            crate::win_reg::read_hkcu_string(UNINSTALL_SUBKEY, "InstallLocation")
        else {
            return;
        };
        if crate::normalize_windows_path(Path::new(&install_loc))
            == crate::normalize_windows_path(exe_dir)
        {
            if crate::win_reg::read_hkcu_string(UNINSTALL_SUBKEY, "DisplayVersion")
                .ok()
                .flatten()
                .as_deref()
                != Some(version)
            {
                let _ =
                    crate::win_reg::write_hkcu_string(UNINSTALL_SUBKEY, "DisplayVersion", version);
            }
            let icon = format!("{},0", crate::strip_verbatim_prefix(current_exe).display());
            if crate::win_reg::read_hkcu_string(UNINSTALL_SUBKEY, "DisplayIcon")
                .ok()
                .flatten()
                .as_deref()
                != Some(icon.as_str())
            {
                let _ = crate::win_reg::write_hkcu_string(UNINSTALL_SUBKEY, "DisplayIcon", &icon);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (current_exe, version);
    }
}
