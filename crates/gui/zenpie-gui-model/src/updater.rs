use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

pub use zenpie_api::{OtaChannelDto, OtaPreferencesDto, OtaSnapshotDto};
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::spawn_apply_helper;
pub use zenpie_x::ota::{
    AssetFamily, OtaConfig, OtaDriver, OtaError, OtaPhase, OtaStatus, PendingUpdate,
    PreparedUpdate, ReleaseOffer, UpdateChannel, UpdatePreferences, UpdateState,
};
use zenpie_x::ota::{
    DownloadPrep, check_latest_cached, cleanup_previous_binaries, cleanup_stale_stages,
    detect_external_package_manager, download_and_stage_with_progress, http_client,
    is_update_disabled, reconcile_pending_update, sync_windows_uninstall_version,
};

use crate::daemonctl::stop_local_daemon_blocking;
use crate::i18n::{HostKey, Locale, current_locale, host_f, host_fmt, host_t, host_text};
use crate::session::OtaSnapshot;

static OTA_APPLY_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static GUI_UI_BUSY_FLAG: OnceLock<RwLock<Option<Arc<AtomicBool>>>> = OnceLock::new();
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(200);
const PEER_QUIESCE_TIMEOUT: Duration = Duration::from_secs(3);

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
        relaunch_tray: bool,
    ) -> PendingUpdate {
        if is_update_disabled() {
            return PendingUpdate::None;
        }
        if detect_external_package_manager(current_exe).is_some() {
            return PendingUpdate::None;
        }
        let expected_args = gui_relaunch_args(dirs, relaunch_tray);
        let pending = reconcile_pending_update(
            &dirs.data,
            AssetFamily::Gui,
            current_version,
            |manifest_path, manifest| {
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
            },
        );
        if matches!(pending, PendingUpdate::Armed(_)) {
            return pending;
        }
        let ver = match &pending {
            PendingUpdate::Applied(v) => v.as_str(),
            _ => current_version,
        };
        let cleanup_data = dirs.data.clone();
        let cleanup_exe = current_exe.to_path_buf();
        let sync_ver = ver.to_string();
        let _ = std::thread::Builder::new()
            .name("zenpie-ota-cleanup".into())
            .spawn(move || {
                let _ = cleanup_stale_stages(&std::env::temp_dir());
                cleanup_previous_binaries(
                    &cleanup_data,
                    AssetFamily::Gui,
                    std::slice::from_ref(&cleanup_exe),
                );
                sync_windows_uninstall_version(AssetFamily::Gui, &cleanup_exe, &sync_ver);
            });
        pending
    }
}

pub fn gui_relaunch_args(dirs: &Dirs, relaunch_tray: bool) -> Vec<String> {
    let mut out = Vec::new();
    if relaunch_tray {
        out.push("--tray".to_string());
    }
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

fn state_from_driver(driver: &OtaDriver) -> UpdateState {
    if let Some(prepared) = driver.verify_staged() {
        return match &driver.status().phase {
            OtaPhase::Applying { version } => UpdateState::Applying {
                version: version.clone(),
            },
            _ => UpdateState::Ready(prepared),
        };
    }
    let status = driver.status();
    match &status.phase {
        OtaPhase::Checking => UpdateState::Checking,
        OtaPhase::Available => status
            .offer
            .clone()
            .map_or(UpdateState::Idle, UpdateState::Available),
        OtaPhase::Downloading { version, .. } => UpdateState::Downloading {
            version: version.clone(),
        },
        OtaPhase::Applying { version } => UpdateState::Applying {
            version: version.clone(),
        },
        OtaPhase::Ready { .. } => UpdateState::Idle,
        OtaPhase::UpToDate => UpdateState::UpToDate,
        OtaPhase::Failed { message } => UpdateState::Failed(message.clone()),
        OtaPhase::Idle | OtaPhase::ManagedExternally { .. } => UpdateState::Idle,
    }
}

pub fn hint_for_state_for(state: &UpdateState, prefix: &str, locale: Locale) -> Option<String> {
    match state {
        UpdateState::Ready(p) => Some(host_fmt(
            locale,
            HostKey::UpdaterHintReady,
            &[("prefix", prefix), ("version", &p.version)],
        )),
        UpdateState::Available(o) => Some(host_fmt(
            locale,
            HostKey::UpdaterHintAvailable,
            &[("prefix", prefix), ("version", &o.version)],
        )),
        UpdateState::Downloading { version } => Some(host_fmt(
            locale,
            HostKey::UpdaterHintDownloading,
            &[("prefix", prefix), ("version", version)],
        )),
        UpdateState::Applying { version } => Some(host_fmt(
            locale,
            HostKey::UpdaterHintApplying,
            &[("prefix", prefix), ("version", version)],
        )),
        _ => None,
    }
}

fn hint_for_state(state: &UpdateState, prefix: &str) -> Option<String> {
    hint_for_state_for(state, prefix, current_locale())
}

#[derive(Clone)]
pub struct GuiOtaManager {
    dirs: Dirs,
    current_exe: PathBuf,
    relaunch_tray: bool,
    driver: Arc<Mutex<OtaDriver>>,
    in_flight: Arc<AtomicBool>,
}

impl GuiOtaManager {
    pub fn new(dirs: Dirs, relaunch_tray: bool) -> Self {
        let current_exe = std::env::current_exe().unwrap_or_default();
        let cfg = OtaConfig::official(AssetFamily::Gui, env!("CARGO_PKG_VERSION"));
        let mut driver = OtaDriver::new(cfg, dirs.clone(), current_exe.clone());
        let _ = driver.reload_from_disk();
        Self {
            dirs,
            current_exe,
            relaunch_tray,
            driver: Arc::new(Mutex::new(driver)),
            in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    fn lock_driver(&self) -> std::sync::MutexGuard<'_, OtaDriver> {
        self.driver.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn snapshot(&self) -> OtaSnapshot {
        let driver = self.lock_driver();
        Self::snapshot_from(&driver)
    }

    pub fn can_auto_attempt(&self, version: &str) -> bool {
        self.lock_driver().can_auto_attempt(version)
    }

    fn snapshot_from(driver: &OtaDriver) -> OtaSnapshot {
        let state = state_from_driver(driver);
        let locale = current_locale();
        let topbar_hint = hint_for_state_for(
            &state,
            host_text(locale, HostKey::OpsOtaClientLabel),
            locale,
        );
        OtaSnapshot {
            prefs: driver.prefs().clone(),
            state,
            status: driver.status().clone(),
            topbar_hint,
            auto_disabled: DesktopUpdater::auto_disabled(),
        }
    }

    pub fn set_prefs(&self, prefs: UpdatePreferences) -> Result<OtaSnapshot, String> {
        let mut driver = self.lock_driver();
        driver.set_prefs(prefs).map_err(|e| e.to_string())?;
        Ok(Self::snapshot_from(&driver))
    }

    pub async fn check(&self, manual: bool) -> Result<(OtaSnapshot, Option<ReleaseOffer>), String> {
        let (cfg, cache_path) = {
            let mut driver = self.lock_driver();
            driver.begin_check().map_err(|e| e.to_string())?
        };
        let res = match http_client() {
            Ok(client) => check_latest_cached(&client, &cfg, &cache_path, manual).await,
            Err(err) => Err(err),
        };
        let mut driver = self.lock_driver();
        let recorded = driver.record_check_outcome(res, manual);
        let snap = Self::snapshot_from(&driver);
        match recorded {
            Ok(offer) => Ok((snap, offer)),
            Err(err) => Err(err.to_string()),
        }
    }

    pub async fn download<F>(
        &self,
        offer: ReleaseOffer,
        manual: bool,
        on_update: F,
    ) -> Result<(OtaSnapshot, PreparedUpdate), String>
    where
        F: Fn(OtaSnapshot) + Send + Sync + 'static,
    {
        if self.in_flight.swap(true, Ordering::AcqRel) {
            return Err(host_t(HostKey::UpdaterGuiInProgress).into());
        }
        struct FlagGuard(Arc<AtomicBool>);
        impl Drop for FlagGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = FlagGuard(Arc::clone(&self.in_flight));

        let prep = {
            let mut driver = self.lock_driver();
            let res = driver.begin_download(&offer, manual);
            if res.is_ok() {
                on_update(Self::snapshot_from(&driver));
            }
            res.map_err(|e| e.to_string())?
        };
        let (config, data_dir, target_dir) = match prep {
            DownloadPrep::AlreadyReady(prepared) => {
                let snap = self.snapshot();
                on_update(snap.clone());
                return Ok((snap, prepared));
            }
            DownloadPrep::Proceed {
                config,
                data_dir,
                target_dir,
            } => (config, data_dir, target_dir),
        };

        let on_update = Arc::new(on_update);
        let driver_for_cb = Arc::clone(&self.driver);
        let on_update_cb = Arc::clone(&on_update);
        let ver_for_cb = offer.version.clone();
        let last_emit = Arc::new(Mutex::new(Instant::now()));

        let res = match http_client() {
            Ok(client) => {
                download_and_stage_with_progress(
                    &client,
                    &config,
                    &offer,
                    &data_dir,
                    &target_dir,
                    move |done, total| {
                        let should_emit = {
                            let mut last = last_emit.lock().unwrap_or_else(PoisonError::into_inner);
                            if last.elapsed() >= PROGRESS_EMIT_INTERVAL
                                || total.is_some_and(|t| done >= t)
                            {
                                *last = Instant::now();
                                true
                            } else {
                                false
                            }
                        };
                        if should_emit {
                            let snap = {
                                let mut drv =
                                    driver_for_cb.lock().unwrap_or_else(PoisonError::into_inner);
                                drv.record_download_progress(&ver_for_cb, done, total);
                                Self::snapshot_from(&drv)
                            };
                            on_update_cb(snap);
                        }
                    },
                )
                .await
            }
            Err(err) => Err(err),
        };

        let mut driver = self.lock_driver();
        let finished = driver.finish_download(res, manual);
        let snap = Self::snapshot_from(&driver);
        drop(driver);
        on_update(snap.clone());
        match finished {
            Ok(prepared) => Ok((snap, prepared)),
            Err(err) => Err(err.to_string()),
        }
    }

    pub fn mark_applying(&self) -> Result<(String, OtaSnapshot), String> {
        let mut driver = self.lock_driver();
        let prepared = driver
            .verify_staged()
            .ok_or_else(|| host_t(HostKey::UpdaterGuiPackageNotFound).to_string())?;
        driver.begin_applying(&prepared.version);
        Ok((prepared.version, Self::snapshot_from(&driver)))
    }

    pub fn apply_ready(&self) -> Result<String, String> {
        if OTA_APPLY_IN_PROGRESS.swap(true, Ordering::AcqRel) {
            return Err(host_t(HostKey::UpdaterGuiRestarting).into());
        }
        struct ApplyResetGuard;
        impl Drop for ApplyResetGuard {
            fn drop(&mut self) {
                OTA_APPLY_IN_PROGRESS.store(false, Ordering::Release);
            }
        }
        let reset_guard = ApplyResetGuard;

        let prepared = {
            let mut driver = self.lock_driver();
            let Some(prepared) = driver.verify_staged() else {
                let _ = driver.reload_from_disk();
                return Err(host_t(HostKey::UpdaterGuiPackageNotFound).into());
            };
            driver.begin_applying(&prepared.version);
            prepared
        };
        let revert_driver = || {
            let mut driver = self.lock_driver();
            let _ = driver.reload_from_disk();
        };

        let mut manifest = prepared.manifest.clone();
        manifest.relaunch_args = gui_relaunch_args(&self.dirs, self.relaunch_tray);
        let manifest_bytes = match zenpie_x::json::to_vec_pretty(&manifest) {
            Ok(b) => b,
            Err(e) => {
                revert_driver();
                let detail = e.to_string();
                return Err(host_f(
                    HostKey::UpdaterManifestSerializeFailed,
                    &[("detail", &detail)],
                ));
            }
        };
        if let Err(e) = zenpie_x::atomic_write(&prepared.manifest_path, &manifest_bytes) {
            revert_driver();
            let detail = e.to_string();
            return Err(host_f(
                HostKey::UpdaterManifestWriteFailed,
                &[("detail", &detail)],
            ));
        }

        let peer_ipc = if self.relaunch_tray {
            "zenpie-gui"
        } else {
            "zenpie-tray"
        };
        zenpie_x::daemon::quiesce_ipc_peer_blocking(
            &self.dirs.runtime,
            peer_ipc,
            PEER_QUIESCE_TIMEOUT,
        );

        let armed = match spawn_apply_helper(
            &self.dirs.data,
            Some(&self.dirs.runtime),
            &prepared.manifest_path,
            &self.current_exe,
            &[std::process::id()],
            true,
            true,
        ) {
            Ok(armed) => armed,
            Err(e) => {
                revert_driver();
                return Err(e.to_string());
            }
        };
        armed.keep_until_exit();
        std::mem::forget(reset_guard);
        Ok(prepared.version)
    }
}

pub fn ota_snapshot_from_dto(dto: OtaSnapshotDto) -> OtaSnapshot {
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
            UpdateState::Ready(PreparedUpdate {
                version: version.clone(),
                manifest_path: PathBuf::new(),
                manifest: zenpie_x::ota::PendingManifest {
                    version,
                    family: AssetFamily::Gateway,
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
                .unwrap_or_else(|| host_t(HostKey::UpdaterUpdateFailed))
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
    let topbar_hint = dto
        .topbar_hint
        .or_else(|| hint_for_state(&state, host_t(HostKey::OpsOtaGatewayLabel)));
    OtaSnapshot {
        prefs,
        state,
        status,
        topbar_hint,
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
