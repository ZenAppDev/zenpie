use std::path::PathBuf;

use crate::dirs::Dirs;

use super::locks::{ExternalPackageManager, detect_external_package_manager};
use super::replace::{ensure_target_writable, writable_target_dir_for_exe};
use super::status::{BlockedVersions, OtaMachine, OtaPhase, OtaStatus};
use super::{OtaConfig, OtaError, PreparedUpdate, ReleaseOffer, UpdatePreferences};

#[derive(Debug, Clone)]
pub enum DownloadPrep {
    AlreadyReady(PreparedUpdate),
    Proceed {
        config: OtaConfig,
        data_dir: PathBuf,
        target_dir: PathBuf,
    },
}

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
        let current_exe = if config.family.supports_macos_dmg() {
            super::resolve_main_app_exe(&current_exe)
        } else {
            crate::strip_verbatim_prefix(&current_exe)
        };
        let prefs = UpdatePreferences::load_from_dirs(&dirs);
        config.channel = prefs.channel;
        config = config.with_prefer_macos_dmg_for_exe(&current_exe);
        let mut status = OtaStatus::load(&dirs.data, config.family);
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

    pub fn prefs(&self) -> &UpdatePreferences {
        &self.prefs
    }
    pub fn status(&self) -> &OtaStatus {
        &self.status
    }
    pub fn external_manager(&self) -> Option<ExternalPackageManager> {
        detect_external_package_manager(&self.current_exe)
    }

    fn save_status(&self) {
        let _ = self.status.save(&self.dirs.data, self.config.family);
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
        BlockedVersions::unblock(&self.dirs.data, self.config.family, version);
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
        self.status = OtaStatus::load(&self.dirs.data, self.config.family);
        if self.status.channel != self.prefs.channel {
            OtaMachine::apply_channel_switch(
                &self.dirs.data,
                self.config.family,
                &mut self.status,
                self.prefs.channel,
            );
        }
        if self.refresh_external_manager_phase().is_some() {
            return None;
        }
        if let Some(prepared) = self.verify_staged() {
            let was_applying = matches!(self.status.phase, OtaPhase::Applying { .. });
            self.status.set_ready_from(&prepared);
            if was_applying {
                self.save_status();
            }
            return Some(prepared);
        }
        if matches!(
            self.status.phase,
            OtaPhase::Ready { .. } | OtaPhase::Applying { .. }
        ) {
            self.status.phase = OtaPhase::Idle;
            self.status.staged_sha256 = None;
            self.status.staged_at = None;
            self.save_status();
        }
        None
    }

    pub fn begin_applying(&mut self, version: &str) {
        self.status.phase = OtaPhase::Applying {
            version: version.to_string(),
        };
        self.status.last_error = None;
        self.save_status();
    }

    pub fn config(&self) -> &OtaConfig {
        &self.config
    }

    pub fn verify_staged(&self) -> Option<PreparedUpdate> {
        OtaMachine::verify_staged_manifest(
            &self.dirs.data,
            self.config.family,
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
        OtaMachine::apply_channel_switch(
            &self.dirs.data,
            self.config.family,
            &mut self.status,
            self.prefs.channel,
        );
    }

    pub fn can_auto_attempt(&self, version: &str) -> bool {
        OtaMachine::can_auto_attempt(&self.status, version, crate::now_unix_secs())
    }

    pub fn record_auto_failure(&mut self, err: &OtaError) {
        OtaMachine::record_auto_failure(&mut self.status, err, crate::now_unix_secs());
        self.save_status();
    }

    pub fn begin_check(&mut self) -> Result<(OtaConfig, PathBuf), OtaError> {
        self.ensure_not_externally_managed()?;
        self.status.phase = OtaPhase::Checking;
        self.status.last_error = None;
        self.save_status();
        Ok((self.config.clone(), self.dirs.ota_cache_path()))
    }

    pub fn record_check_outcome(
        &mut self,
        result: Result<Option<ReleaseOffer>, OtaError>,
        manual: bool,
    ) -> Result<Option<ReleaseOffer>, OtaError> {
        self.status.checked_at = Some(crate::now_unix_secs());
        let ready_version = match &self.status.phase {
            OtaPhase::Ready { version, .. } => Some(version.clone()),
            _ => None,
        };
        let out = match result {
            Ok(Some(offer)) => {
                if manual {
                    self.unblock(&offer.version);
                } else if BlockedVersions::is_blocked(
                    &self.dirs.data,
                    self.config.family,
                    &offer.version,
                ) {
                    self.status.phase = OtaPhase::UpToDate;
                    self.status.offer = None;
                    self.save_status();
                    return Ok(None);
                }
                self.status.offer = Some(offer.clone());
                self.status.last_error = None;
                if ready_version.as_deref() != Some(offer.version.as_str()) {
                    if ready_version.is_some() {
                        self.status.staged_sha256 = None;
                        self.status.staged_at = None;
                    }
                    self.status.phase = OtaPhase::Available;
                }
                Ok(Some(offer))
            }
            Ok(None) => {
                self.status.offer = None;
                self.status.last_error = None;
                if ready_version.is_none() {
                    self.status.phase = OtaPhase::UpToDate;
                }
                Ok(None)
            }
            Err(err) => {
                let msg = err.to_string();
                self.status.last_error = Some(msg.clone());
                if !manual {
                    self.record_auto_failure(&err);
                }
                if ready_version.is_none() {
                    self.status.phase = OtaPhase::Failed { message: msg };
                }
                Err(err)
            }
        };
        self.save_status();
        out
    }

    pub fn begin_download(
        &mut self,
        offer: &ReleaseOffer,
        manual: bool,
    ) -> Result<DownloadPrep, OtaError> {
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
            return Ok(DownloadPrep::AlreadyReady(existing));
        }
        let target_dir = self
            .current_exe
            .parent()
            .ok_or_else(|| OtaError::Io("无法确定当前安装目录".into()))?
            .to_path_buf();
        let writable_dir =
            writable_target_dir_for_exe(&self.current_exe, offer.asset_name.ends_with(".dmg"))?;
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
        Ok(DownloadPrep::Proceed {
            config: self.config.clone(),
            data_dir: self.dirs.data.clone(),
            target_dir,
        })
    }

    pub fn record_download_progress(
        &mut self,
        version: &str,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    ) {
        self.status.downloaded_bytes = downloaded_bytes;
        self.status.total_bytes = total_bytes;
        self.status.phase = OtaPhase::Downloading {
            version: version.to_string(),
            downloaded_bytes,
            total_bytes,
        };
    }

    pub fn finish_download(
        &mut self,
        result: Result<PreparedUpdate, OtaError>,
        manual: bool,
    ) -> Result<PreparedUpdate, OtaError> {
        let out = match result {
            Ok(prepared) => {
                self.status.set_ready_from(&prepared);
                self.status.staged_at = Some(crate::now_unix_secs());
                self.status.previous_version = Some(self.config.current_version.clone());
                self.status.last_error = None;
                Ok(prepared)
            }
            Err(err) => {
                self.status.set_failed(err.to_string());
                if !manual {
                    self.record_auto_failure(&err);
                }
                Err(err)
            }
        };
        self.save_status();
        out
    }
}
