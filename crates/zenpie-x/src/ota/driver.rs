use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::dirs::Dirs;

use super::locks::{ExternalPackageManager, OtaLock, detect_external_package_manager};
use super::replace::ensure_target_writable;
use super::stage::download_and_stage_with_progress;
use super::status::{BlockedVersions, OtaMachine, OtaPhase, OtaStatus};
use super::{
    HttpClient, OtaConfig, OtaError, PreparedUpdate, ReleaseOffer, UpdatePreferences,
    check_latest_cached,
};

#[derive(Debug, Clone)]
pub struct OtaDriver {
    config: OtaConfig,
    dirs: Dirs,
    current_exe: PathBuf,
    prefs: UpdatePreferences,
    status: OtaStatus,
}

impl OtaDriver {
    pub fn new(mut config: OtaConfig, dirs: Dirs, current_exe: PathBuf) -> Self {
        let current_exe = super::resolve_main_app_exe(&current_exe);
        let prefs = UpdatePreferences::load_from_dirs(&dirs);
        config.channel = prefs.channel;
        if cfg!(target_os = "macos")
            && config.os == "macos"
            && config.arch == "aarch64"
            && super::macos_app_bundle_root(&current_exe).is_some()
        {
            config.prefer_macos_dmg = true;
        }
        let mut status = OtaStatus::load(&dirs.data);
        status.channel = prefs.channel;
        let mut driver = Self {
            config,
            dirs,
            current_exe,
            prefs,
            status,
        };
        driver.refresh_external_manager_phase();
        driver
    }

    pub fn config(&self) -> &OtaConfig {
        &self.config
    }
    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }
    pub fn current_exe(&self) -> &Path {
        &self.current_exe
    }
    pub fn prefs(&self) -> &UpdatePreferences {
        &self.prefs
    }
    pub fn status(&self) -> &OtaStatus {
        &self.status
    }
    pub fn status_mut(&mut self) -> &mut OtaStatus {
        &mut self.status
    }
    pub fn update_dir(&self) -> PathBuf {
        self.dirs.data.join("update")
    }
    pub fn external_manager(&self) -> Option<ExternalPackageManager> {
        detect_external_package_manager(&self.current_exe)
    }

    fn save_status(&self) {
        let _ = self.status.save(&self.dirs.data);
    }

    fn ensure_not_externally_managed(&mut self) -> Result<(), OtaError> {
        if let Some(mgr) = self.refresh_external_manager_phase() {
            return Err(OtaError::ManagedExternally {
                manager: mgr.display_name().to_string(),
                command: mgr.upgrade_command().to_string(),
            });
        }
        Ok(())
    }

    fn unblock(&mut self, version: &str) {
        BlockedVersions::unblock(&self.dirs.data, version);
        self.status.blocked_versions.retain(|v| v != version);
    }

    pub fn refresh_external_manager_phase(&mut self) -> Option<ExternalPackageManager> {
        let mgr = self.external_manager()?;
        if !matches!(self.status.phase, OtaPhase::ManagedExternally { manager } if manager == mgr) {
            self.status.phase = OtaPhase::ManagedExternally { manager: mgr };
            self.save_status();
        }
        Some(mgr)
    }

    pub fn reload_from_disk(&mut self) -> Option<PreparedUpdate> {
        self.prefs = UpdatePreferences::load_from_dirs(&self.dirs);
        self.config.channel = self.prefs.channel;
        self.status = OtaStatus::load(&self.dirs.data);
        if self.status.channel != self.prefs.channel {
            OtaMachine::apply_channel_switch(&self.dirs.data, &mut self.status, self.prefs.channel);
        }
        if self.refresh_external_manager_phase().is_some() {
            return None;
        }
        if let Some(prepared) = self.verify_staged() {
            self.status.set_ready_from(&prepared);
            return Some(prepared);
        }
        if matches!(self.status.phase, OtaPhase::Ready { .. }) {
            self.status.phase = OtaPhase::Idle;
            self.status.staged_sha256 = None;
            self.status.staged_at = None;
            self.save_status();
        }
        None
    }

    pub fn verify_staged(&self) -> Option<PreparedUpdate> {
        OtaMachine::verify_staged_manifest(
            &self.dirs.data,
            &self.config.current_version,
            &self.current_exe,
            self.config.channel,
        )
    }

    pub fn set_prefs(&mut self, prefs: UpdatePreferences) -> Result<(), OtaError> {
        prefs.save(&self.dirs.config)?;
        self.adopt_prefs(prefs);
        Ok(())
    }

    pub fn adopt_prefs(&mut self, prefs: UpdatePreferences) {
        self.prefs = prefs;
        self.config.channel = self.prefs.channel;
        OtaMachine::apply_channel_switch(&self.dirs.data, &mut self.status, self.prefs.channel);
    }

    pub fn try_acquire_lock(&self) -> Option<OtaLock> {
        OtaLock::try_acquire(&self.update_dir())
    }

    pub fn can_auto_attempt(&self, version: &str) -> bool {
        OtaMachine::can_auto_attempt(&self.status, version, crate::now_unix_secs())
    }

    pub fn retry_after_delay(&self) -> Option<Duration> {
        let now = crate::now_unix_secs();
        let until = self.status.retry_after_unix?;
        (until > now).then(|| Duration::from_secs(until - now))
    }

    pub fn record_auto_failure(&mut self, err: &OtaError) {
        OtaMachine::record_auto_failure(&mut self.status, err, crate::now_unix_secs());
        self.save_status();
    }

    pub fn reset_auto_failures(&mut self) {
        self.status.auto_failures = 0;
        self.status.retry_after_unix = None;
        self.status.last_error = None;
        self.save_status();
    }

    pub async fn check_cached(
        &mut self,
        client: &HttpClient,
        force: bool,
    ) -> Result<Option<ReleaseOffer>, OtaError> {
        self.ensure_not_externally_managed()?;
        self.status.phase = OtaPhase::Checking;
        self.status.last_error = None;
        self.save_status();
        let res =
            check_latest_cached(client, &self.config, &self.dirs.ota_cache_path(), force).await;
        self.record_check_outcome(res, force)
    }

    pub fn record_check_outcome(
        &mut self,
        result: Result<Option<ReleaseOffer>, OtaError>,
        manual: bool,
    ) -> Result<Option<ReleaseOffer>, OtaError> {
        self.status.checked_at = Some(crate::now_unix_secs());
        let is_ready = matches!(self.status.phase, OtaPhase::Ready { .. });
        let out = match result {
            Ok(Some(offer)) => {
                if manual {
                    self.unblock(&offer.version);
                } else if BlockedVersions::is_blocked(&self.dirs.data, &offer.version) {
                    self.status.phase = OtaPhase::UpToDate;
                    self.status.offer = None;
                    self.save_status();
                    return Ok(None);
                }
                self.status.offer = Some(offer.clone());
                self.status.last_error = None;
                if !is_ready {
                    self.status.phase = OtaPhase::Available;
                }
                Ok(Some(offer))
            }
            Ok(None) => {
                self.status.offer = None;
                self.status.last_error = None;
                if !is_ready {
                    self.status.phase = OtaPhase::UpToDate;
                }
                Ok(None)
            }
            Err(err) => {
                let msg = err.to_string();
                self.status.last_error = Some(msg.clone());
                if !is_ready {
                    self.status.phase = OtaPhase::Failed { message: msg };
                }
                Err(err)
            }
        };
        self.save_status();
        out
    }

    pub async fn download_and_stage_with_progress<F>(
        &mut self,
        client: &HttpClient,
        offer: &ReleaseOffer,
        manual: bool,
        on_progress: F,
    ) -> Result<PreparedUpdate, OtaError>
    where
        F: Fn(u64, Option<u64>) + Send + Sync + 'static,
    {
        self.ensure_not_externally_managed()?;
        if manual {
            self.unblock(&offer.version);
        }
        if let Some(existing) = self.verify_staged()
            && OtaMachine::should_skip_download_for_fresh_staged(
                &existing,
                self.status.staged_at,
                offer,
                crate::now_unix_secs(),
                manual,
            )
        {
            self.status.set_ready_from(&existing);
            self.save_status();
            return Ok(existing);
        }
        let target_dir = self
            .current_exe
            .parent()
            .ok_or_else(|| OtaError::Io("无法确定当前安装目录".into()))?;
        let writable_dir = if offer.asset_name.ends_with(".dmg")
            && let Some(bundle) = super::macos_app_bundle_root(&self.current_exe)
            && let Some(parent) = bundle.parent()
        {
            parent.to_path_buf()
        } else {
            target_dir.to_path_buf()
        };
        ensure_target_writable(&writable_dir)?;

        self.status.offer = Some(offer.clone());
        self.status.downloaded_bytes = 0;
        self.status.total_bytes = None;
        self.status.last_error = None;
        self.status.phase = OtaPhase::Downloading {
            version: offer.version.clone(),
            downloaded_bytes: 0,
            total_bytes: None,
        };
        self.save_status();

        let out = match download_and_stage_with_progress(
            client,
            &self.config,
            offer,
            &self.dirs.data,
            target_dir,
            on_progress,
        )
        .await
        {
            Ok(prepared) => {
                self.status.set_ready_from(&prepared);
                self.status.staged_at = Some(crate::now_unix_secs());
                self.status.previous_version = Some(self.config.current_version.clone());
                self.status.last_error = None;
                Ok(prepared)
            }
            Err(err) => {
                self.status.set_failed(err.to_string());
                Err(err)
            }
        };
        self.save_status();
        out
    }
}
