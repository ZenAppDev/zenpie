use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

pub use zenpie_api::{OtaChannelDto, OtaPreferencesDto, OtaSnapshotDto};
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::spawn_apply_helper;
pub use zenpie_x::ota::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, ExternalPackageManager, IdleAutoUpdateCheck, OtaError, OtaPhase,
    OtaStatus, PendingUpdate, ReleaseOffer, SemVer, UpdateChannel, UpdatePreferences, UpdateState,
};
use zenpie_x::ota::{
    cleanup_previous_binaries, cleanup_stale_stages, detect_external_package_manager,
    is_update_disabled, reconcile_pending_update,
};

use crate::daemonctl::stop_local_daemon_blocking;

static OTA_APPLY_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

static GUI_UI_BUSY_FLAG: OnceLock<RwLock<Option<Arc<AtomicBool>>>> = OnceLock::new();

pub fn register_gui_ui_busy(flag: Arc<AtomicBool>) {
    let slot = GUI_UI_BUSY_FLAG.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = slot.write() {
        *guard = Some(flag);
    }
}

pub fn is_gui_ui_busy() -> bool {
    GUI_UI_BUSY_FLAG
        .get()
        .and_then(|slot| slot.read().ok())
        .and_then(|guard| guard.as_ref().map(|f| f.load(Ordering::Acquire)))
        .unwrap_or(false)
}

pub fn is_ota_apply_in_progress() -> bool {
    OTA_APPLY_IN_PROGRESS.load(Ordering::Acquire)
}

pub fn set_ota_apply_in_progress(in_progress: bool) {
    OTA_APPLY_IN_PROGRESS.store(in_progress, Ordering::Release);
}

pub struct DesktopUpdater;

impl DesktopUpdater {
    pub fn auto_disabled() -> bool {
        is_update_disabled()
    }

    pub fn startup_reconcile(
        dirs: &Dirs,
        current_exe: &Path,
        current_version: &str,
        mode_flag: &str,
    ) -> PendingUpdate {
        if is_update_disabled() {
            return PendingUpdate::None;
        }
        let _ = cleanup_stale_stages(&std::env::temp_dir());
        cleanup_previous_binaries(&dirs.data, std::slice::from_ref(&current_exe.to_path_buf()));
        if detect_external_package_manager(current_exe).is_some() {
            return PendingUpdate::None;
        }
        let expected_args = desktop_relaunch_args(dirs, mode_flag);
        let pending =
            reconcile_pending_update(&dirs.data, current_version, |manifest_path, manifest| {
                let mut updated = manifest.clone();
                if updated.relaunch_args != expected_args {
                    updated.relaunch_args = expected_args.clone();
                    let bytes = zenpie_x::json::to_vec_pretty(&updated)
                        .map_err(|e| OtaError::InvalidManifest(e.to_string()))?;
                    zenpie_x::atomic_write(manifest_path, &bytes)
                        .map_err(|e| OtaError::Io(e.to_string()))?;
                }
                let armed = spawn_apply_helper(
                    &dirs.data,
                    Some(&dirs.runtime),
                    manifest_path,
                    current_exe,
                    &[std::process::id()],
                    true,
                    true,
                )?;
                armed.keep_until_exit();
                Ok(())
            });
        if let PendingUpdate::Applied(ref ver) = pending {
            zenpie_x::ota::sync_windows_uninstall_version(current_exe, ver);
        }
        pending
    }
}

fn desktop_relaunch_args(dirs: &Dirs, mode_flag: &str) -> Vec<String> {
    let mut out = vec![mode_flag.to_string()];
    let root = dirs.root_dir();
    let is_default = zenpie_x::dirs::home_dir()
        .map(|h| h.join(".zenpie"))
        .as_deref()
        == Some(&root);
    if !is_default {
        out.push("--home".to_string());
        out.push(root.to_string_lossy().into_owned());
    }
    out
}

pub fn has_pending_update(data_dir: &Path, current_version: &str) -> bool {
    let manifest_path = data_dir.join("update").join("manifest.json");
    let Ok(raw) = std::fs::read(&manifest_path) else {
        return false;
    };
    let Ok(manifest) = zenpie_x::json::from_slice::<zenpie_x::ota::PendingManifest>(&raw) else {
        return false;
    };
    let (Some(cur), Some(target)) = (
        SemVer::parse(current_version),
        SemVer::parse(&manifest.version),
    ) else {
        return false;
    };
    target > cur && !manifest.entries.is_empty()
}

pub fn drain_local_daemon_blocking(
    runtime_dir: &Path,
    daemon_bin: Option<&Path>,
    deadline: Duration,
) {
    if let Err(err) = stop_local_daemon_blocking(runtime_dir, daemon_bin, deadline) {
        tracing::warn!(
            runtime = %runtime_dir.display(),
            "best-effort local zenpie service stop did not complete cleanly before OTA swap: {err}"
        );
    }
}

pub fn ota_snapshot_from_dto(dto: OtaSnapshotDto) -> super::session::OtaSnapshot {
    let prefs = UpdatePreferences {
        channel: match dto.prefs.channel {
            OtaChannelDto::Stable => UpdateChannel::Stable,
            OtaChannelDto::Prerelease => UpdateChannel::Prerelease,
        },
        auto_check: dto.prefs.auto_check,
        auto_download: dto.prefs.auto_download,
        auto_apply_when_idle: dto.prefs.auto_apply,
        auto_update_plugins: dto.prefs.auto_update_plugins,
        auto_update_skills: dto.prefs.auto_update_skills,
    };
    let state = match dto
        .state
        .get("kind")
        .and_then(zenpie_x::json::Value::as_str)
    {
        Some("checking") => UpdateState::Checking,
        Some("available") => dto
            .state
            .get("offer")
            .and_then(|v| zenpie_x::json::from_value::<ReleaseOffer>(v.clone()).ok())
            .map_or(UpdateState::Idle, UpdateState::Available),
        Some("downloading") => {
            let version = dto
                .state
                .get("version")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            UpdateState::Downloading { version }
        }
        Some("ready") => {
            let version = dto
                .state
                .get("version")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let notes = dto
                .state
                .get("notes")
                .and_then(zenpie_x::json::Value::as_str)
                .map(str::to_string);
            let notes_url = dto
                .state
                .get("notes_url")
                .and_then(zenpie_x::json::Value::as_str)
                .map(str::to_string);
            UpdateState::Ready(zenpie_x::ota::PreparedUpdate {
                version: version.clone(),
                manifest_path: PathBuf::new(),
                manifest: zenpie_x::ota::PendingManifest {
                    version,
                    family: zenpie_x::ota::AssetFamily::Zenpie,
                    entries: Vec::new(),
                    app_bundle: None,
                    relaunch_target: None,
                    relaunch_args: Vec::new(),
                    release_notes: notes,
                    notes_url,
                },
            })
        }
        Some("up_to_date") => UpdateState::UpToDate,
        Some("applying") => {
            let version = dto
                .state
                .get("version")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            UpdateState::Applying { version }
        }
        Some("failed") => {
            let msg = dto
                .state
                .get("message")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or("更新失败")
                .to_string();
            UpdateState::Failed(msg)
        }
        _ => UpdateState::Idle,
    };
    let mut status: OtaStatus = zenpie_x::json::from_value(dto.status).unwrap_or_default();
    if let UpdateState::Downloading { ref version } = state
        && let Some((done, total)) = dto.download_progress
    {
        status.downloaded_bytes = done;
        status.total_bytes = total;
        status.phase = OtaPhase::Downloading {
            version: version.clone(),
            downloaded_bytes: done,
            total_bytes: total,
        };
    }
    super::session::OtaSnapshot {
        prefs,
        state,
        status,
        topbar_hint: dto.topbar_hint,
        auto_disabled: dto.auto_disabled,
    }
}

pub fn ota_prefs_to_dto(prefs: &UpdatePreferences) -> OtaPreferencesDto {
    OtaPreferencesDto {
        channel: match prefs.channel {
            UpdateChannel::Stable => OtaChannelDto::Stable,
            UpdateChannel::Prerelease => OtaChannelDto::Prerelease,
        },
        auto_check: prefs.auto_check,
        auto_download: prefs.auto_download,
        auto_apply: prefs.auto_apply_when_idle,
        auto_update_plugins: prefs.auto_update_plugins,
        auto_update_skills: prefs.auto_update_skills,
    }
}
