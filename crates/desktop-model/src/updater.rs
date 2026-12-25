use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::{
    ArmedReplacer, ensure_manifest_target_writable, ensure_target_writable, spawn_apply_helper,
    writable_target_dir_for_exe,
};
use zenpie_x::ota::{
    AssetFamily, BlockedVersions, ExternalPackageManager, HttpClient, MAX_AUTO_APPLY_FAILURES,
    OtaConfig, OtaDriver, OtaError, OtaLock, OtaMachine, OtaPhase, OtaStatus, PendingHealth,
    PendingUpdate, PreparedUpdate, ReleaseOffer, SemVer, UpdateChannel, UpdateState,
    auto_apply_backoff, check_latest, check_latest_cached, cleanup_previous_binaries,
    cleanup_stale_stages, detect_external_package_manager, http_client_with_network_config,
    is_update_disabled, reconcile_pending_update,
};
pub use zenpie_x::ota::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, IdleAutoUpdateCheck, IdleAutoUpdateGuard, UpdatePreferences,
    should_auto_apply_when_idle,
};
use zenpie_x::proxy::{NetworkConfig, load_network_config};

use crate::daemonctl::{
    DEFAULT_STOP_TIMEOUT, DaemonCtl, stop_local_daemon_blocking, stop_running_daemon,
};

const STATUS_UP_TO_DATE_TTL_SECS: u64 = 10 * 60;

static OTA_APPLY_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

pub static OTA_APPLY_TEST_GUARD: Mutex<()> = Mutex::new(());

type OtaChangedHook = Arc<dyn Fn() + Send + Sync>;

static GUI_UI_BUSY_FLAG: OnceLock<RwLock<Option<Arc<AtomicBool>>>> = OnceLock::new();
static LOCAL_OTA_CHANGED_HOOK: OnceLock<RwLock<Option<OtaChangedHook>>> = OnceLock::new();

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

pub fn register_ota_changed_notifier(notifier: Arc<dyn Fn() + Send + Sync>) {
    let slot = LOCAL_OTA_CHANGED_HOOK.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = slot.write() {
        *guard = Some(notifier);
    }
}

pub fn notify_local_ota_changed() {
    let hook = LOCAL_OTA_CHANGED_HOOK
        .get()
        .and_then(|slot| slot.read().ok())
        .and_then(|guard| guard.clone());
    if let Some(cb) = hook {
        cb();
    }
}

pub fn notify_peer_ota_changed_async(runtime_dir: PathBuf, peer_name: &'static str) {
    let _ = std::thread::Builder::new()
        .name(format!("zenpie-ota-notify-{peer_name}"))
        .spawn(move || {
            let ep = zenpie_x::ipc::Endpoint::for_named(&runtime_dir, peer_name);
            let _ = zenpie_x::ipc::call_blocking_ok(
                &ep,
                br#"{"cmd":"ota_changed"}"#,
                Duration::from_millis(300),
            );
        });
}

pub fn auto_update_backoff_deadline(guard: &IdleAutoUpdateGuard) -> Option<tokio::time::Instant> {
    if guard.is_paused_non_retryable() || guard.consecutive_failures() >= MAX_AUTO_APPLY_FAILURES {
        return None;
    }
    let delay = auto_apply_backoff(guard.consecutive_failures());
    (!delay.is_zero()).then(|| tokio::time::Instant::now() + delay)
}

#[derive(Debug)]
pub struct OtaApplyLock {
    lock: Option<OtaLock>,
    release_on_drop: bool,
}

impl OtaApplyLock {
    pub fn try_acquire(update_dir: &Path) -> Option<Self> {
        if OTA_APPLY_IN_PROGRESS.swap(true, Ordering::AcqRel) {
            return None;
        }
        match OtaLock::try_acquire(update_dir) {
            Some(lock) => Some(Self {
                lock: Some(lock),
                release_on_drop: true,
            }),
            None => {
                OTA_APPLY_IN_PROGRESS.store(false, Ordering::Release);
                None
            }
        }
    }

    pub fn keep_until_exit(mut self) {
        self.release_on_drop = false;
        if let Some(lock) = self.lock.take() {
            lock.keep_until_exit();
        }
    }
}

impl Drop for OtaApplyLock {
    fn drop(&mut self) {
        if self.release_on_drop {
            drop(self.lock.take());
            OTA_APPLY_IN_PROGRESS.store(false, Ordering::Release);
        }
    }
}

pub fn is_ota_apply_in_progress() -> bool {
    OTA_APPLY_IN_PROGRESS.load(Ordering::Acquire)
}

#[derive(Debug)]
pub struct DesktopUpdater {
    driver: OtaDriver,
    client: HttpClient,
    state: UpdateState,
    last_offer_notes: Option<(String, Option<String>, Option<String>)>,
}

impl DesktopUpdater {
    pub fn new(
        config: OtaConfig,
        data_dir: PathBuf,
        current_exe: PathBuf,
    ) -> Result<Self, OtaError> {
        let dirs = Dirs::from_data_dir(&data_dir);
        Self::new_with_dirs(config, dirs, current_exe)
    }

    fn build_http_client(dirs: &Dirs) -> Result<HttpClient, OtaError> {
        let net_cfg = load_network_config(dirs)
            .map_err(|e| OtaError::Http(format!("读取网络代理配置失败：{e}")))?;
        http_client_with_network_config(&[], &net_cfg)
    }

    pub fn new_with_dirs(
        config: OtaConfig,
        dirs: Dirs,
        current_exe: PathBuf,
    ) -> Result<Self, OtaError> {
        let driver = OtaDriver::new(config, dirs.clone(), current_exe);
        let client = Self::build_http_client(&dirs).or_else(|err| {
            tracing::warn!("初始化 OTA HTTP 客户端读取 network.toml 失败，回退默认系统代理：{err}");
            http_client_with_network_config(&[], &NetworkConfig::default())
        })?;
        Ok(Self {
            driver,
            client,
            state: UpdateState::Idle,
            last_offer_notes: None,
        })
    }

    pub fn for_current_process_dirs(dirs: Dirs) -> Result<Self, OtaError> {
        let exe = std::env::current_exe().map_err(|e| OtaError::Io(e.to_string()))?;
        Self::new_with_dirs(
            OtaConfig::official(AssetFamily::Zenpie, env!("CARGO_PKG_VERSION")),
            dirs,
            exe,
        )
    }

    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    pub fn status(&self) -> &OtaStatus {
        self.driver.status()
    }

    pub fn external_manager(&self) -> Option<ExternalPackageManager> {
        self.driver.external_manager()
    }

    pub fn previous_version(&self) -> Option<&str> {
        self.driver.status().previous_version.as_deref()
    }

    pub fn download_progress(&self) -> Option<(u64, Option<u64>)> {
        match &self.driver.status().phase {
            OtaPhase::Downloading {
                downloaded_bytes,
                total_bytes,
                ..
            } => Some((*downloaded_bytes, *total_bytes)),
            _ => None,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.state, UpdateState::Ready(_))
    }

    pub fn refresh_http_client(&mut self) -> Result<&HttpClient, OtaError> {
        let client = Self::build_http_client(self.driver.dirs())?;
        self.client = client;
        Ok(&self.client)
    }

    pub fn background_check_params(&self) -> (HttpClient, OtaConfig, PathBuf) {
        (
            self.client.clone(),
            self.driver.config().clone(),
            self.driver.dirs().ota_cache_path(),
        )
    }

    pub fn begin_background_check(
        &mut self,
    ) -> Result<Option<(HttpClient, OtaConfig, PathBuf)>, OtaError> {
        if let Some(mgr) = self.driver.refresh_external_manager_phase() {
            let err = OtaError::ManagedExternally {
                manager: mgr.display_name().to_string(),
                command: mgr.upgrade_command().to_string(),
            };
            self.state = UpdateState::Failed(err.to_string());
            return Err(err);
        }
        if self.state.is_busy_or_ready() {
            return Ok(None);
        }
        if let Err(e) = self.refresh_http_client() {
            self.state = UpdateState::Failed(e.to_string());
            return Err(e);
        }
        self.driver.status_mut().phase = OtaPhase::Checking;
        self.driver.status_mut().last_error = None;
        let _ = self.driver.status().save(&self.driver.dirs().data);
        self.state = UpdateState::Checking;
        Ok(Some(self.background_check_params()))
    }

    pub fn apply_check_result_with_manual(
        &mut self,
        result: Result<Option<ReleaseOffer>, OtaError>,
        manual: bool,
    ) -> &UpdateState {
        if matches!(
            self.state,
            UpdateState::Downloading { .. } | UpdateState::Ready(_)
        ) {
            return &self.state;
        }
        match self.driver.record_check_outcome(result, manual) {
            Ok(Some(offer)) => {
                self.last_offer_notes = Some((
                    offer.version.clone(),
                    offer.release_notes.clone(),
                    offer.notes_url.clone(),
                ));
                self.state = UpdateState::Available(offer);
            }
            Ok(None) => {
                self.state = UpdateState::UpToDate;
            }
            Err(e) => {
                self.state = UpdateState::Failed(e.to_string());
            }
        }
        &self.state
    }

    pub fn load_staged_prepared(&self) -> Option<PreparedUpdate> {
        self.driver.verify_staged()
    }

    pub fn hydrate_staged_from_disk(&mut self) -> bool {
        if self.is_ready() {
            return true;
        }
        if let Some(prepared) = self.load_staged_prepared() {
            self.state = UpdateState::Ready(prepared);
            return true;
        }
        false
    }

    pub fn sync_from_disk(&mut self) -> bool {
        if let Some(prepared) = self.driver.reload_from_disk() {
            self.state = UpdateState::Ready(prepared);
            return true;
        }
        if let Some(mgr) = self.driver.external_manager() {
            let err = OtaError::ManagedExternally {
                manager: mgr.display_name().to_string(),
                command: mgr.upgrade_command().to_string(),
            };
            self.state = UpdateState::Failed(err.to_string());
            return true;
        }
        let status = self.driver.status().clone();
        let update_dir = self.driver.update_dir();
        match status.phase {
            OtaPhase::Downloading { version, .. } if OtaLock::is_locked(&update_dir) => {
                if let Some(offer) = status.offer.as_ref()
                    && offer.version == version
                {
                    self.last_offer_notes = Some((
                        offer.version.clone(),
                        offer.release_notes.clone(),
                        offer.notes_url.clone(),
                    ));
                }
                self.state = UpdateState::Downloading { version };
                true
            }
            OtaPhase::Available => {
                if let Some(offer) = status.offer
                    && let Some(cur) = SemVer::parse(&self.driver.config().current_version)
                    && let Some(target) = SemVer::parse(&offer.version)
                    && target > cur
                    && (!offer.is_prerelease || self.driver.config().channel.allows_prereleases())
                    && !BlockedVersions::is_blocked(&self.driver.dirs().data, &offer.version)
                {
                    self.last_offer_notes = Some((
                        offer.version.clone(),
                        offer.release_notes.clone(),
                        offer.notes_url.clone(),
                    ));
                    self.state = UpdateState::Available(offer);
                    return true;
                }
                self.state = UpdateState::Idle;
                false
            }
            OtaPhase::UpToDate => {
                let fresh = status.checked_at.is_some_and(|at| {
                    zenpie_x::now_unix_secs().saturating_sub(at) < STATUS_UP_TO_DATE_TTL_SECS
                });
                if fresh {
                    self.state = UpdateState::UpToDate;
                    true
                } else {
                    if matches!(self.state, UpdateState::Ready(_)) {
                        self.state = UpdateState::Idle;
                    }
                    false
                }
            }
            OtaPhase::Failed { message } => {
                self.state = UpdateState::Failed(message);
                true
            }
            _ => {
                if matches!(
                    self.state,
                    UpdateState::Ready(_) | UpdateState::Downloading { .. }
                ) {
                    self.state = UpdateState::Idle;
                }
                false
            }
        }
    }

    pub fn hydrate_from_shared_or_staged(&mut self) -> bool {
        if !matches!(self.state, UpdateState::Idle) {
            return true;
        }
        self.sync_from_disk()
    }

    pub fn should_skip_auto_download(&self, offer: &ReleaseOffer, manual: bool) -> bool {
        let Some(existing) = self.driver.verify_staged() else {
            return false;
        };
        OtaMachine::should_skip_download_for_fresh_staged(
            &existing,
            self.driver.status().staged_at,
            offer,
            zenpie_x::now_unix_secs(),
            manual,
        )
    }

    pub fn begin_background_download(
        &mut self,
        version: String,
    ) -> Result<(HttpClient, OtaConfig, PathBuf, PathBuf), OtaError> {
        if let Some(mgr) = self.driver.refresh_external_manager_phase() {
            let err = OtaError::ManagedExternally {
                manager: mgr.display_name().to_string(),
                command: mgr.upgrade_command().to_string(),
            };
            self.state = UpdateState::Failed(err.to_string());
            return Err(err);
        }
        let target_dir = self
            .driver
            .current_exe()
            .parent()
            .ok_or_else(|| OtaError::Io("无法确定当前安装目录".into()))?
            .to_path_buf();
        let writable_dir = writable_target_dir_for_exe(
            self.driver.current_exe(),
            self.driver.config().prefer_macos_dmg,
        )?;
        if let Err(e) = ensure_target_writable(&writable_dir) {
            self.state = UpdateState::Failed(e.to_string());
            return Err(e);
        }
        if let Err(e) = self.refresh_http_client() {
            self.state = UpdateState::Failed(e.to_string());
            return Err(e);
        }
        self.driver.status_mut().downloaded_bytes = 0;
        self.driver.status_mut().total_bytes = None;
        self.driver.status_mut().last_error = None;
        self.driver.status_mut().phase = OtaPhase::Downloading {
            version: version.clone(),
            downloaded_bytes: 0,
            total_bytes: None,
        };
        let _ = self.driver.status().save(&self.driver.dirs().data);
        self.state = UpdateState::Downloading { version };
        Ok((
            self.client.clone(),
            self.driver.config().clone(),
            self.driver.dirs().data.clone(),
            target_dir,
        ))
    }

    pub fn mark_staged(&mut self, prepared: PreparedUpdate) -> Result<&PreparedUpdate, OtaError> {
        if let Err(e) = ensure_manifest_target_writable(&prepared.manifest) {
            self.state = UpdateState::Failed(e.to_string());
            return Err(e);
        }
        let sha = prepared
            .manifest
            .entries
            .first()
            .map(|e| e.sha256.clone())
            .unwrap_or_default();
        self.driver.status_mut().staged_sha256 = Some(sha.clone());
        self.driver.status_mut().staged_at = Some(zenpie_x::now_unix_secs());
        self.driver.status_mut().previous_version =
            Some(self.driver.config().current_version.clone());
        self.driver.status_mut().last_error = None;
        self.driver.status_mut().phase = OtaPhase::Ready {
            version: prepared.version.clone(),
            sha256: sha,
        };
        let _ = self.driver.status().save(&self.driver.dirs().data);
        self.state = UpdateState::Ready(prepared);
        match &self.state {
            UpdateState::Ready(p) => Ok(p),
            _ => unreachable!(),
        }
    }

    pub fn apply_download_progress(
        &mut self,
        version: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    ) {
        self.driver.status_mut().downloaded_bytes = downloaded_bytes;
        self.driver.status_mut().total_bytes = total_bytes;
        self.driver.status_mut().phase = OtaPhase::Downloading {
            version: version.clone(),
            downloaded_bytes,
            total_bytes,
        };
        self.state = UpdateState::Downloading { version };
    }

    pub fn apply_stage_error(&mut self, err: &OtaError) {
        self.driver.status_mut().last_error = Some(err.to_string());
        self.driver.status_mut().phase = OtaPhase::Failed {
            message: err.to_string(),
        };
        let _ = self.driver.status().save(&self.driver.dirs().data);
        self.state = UpdateState::Failed(err.to_string());
    }

    pub fn prefs(&self) -> &UpdatePreferences {
        self.driver.prefs()
    }

    pub fn set_prefs(&mut self, prefs: UpdatePreferences) -> Result<(), OtaError> {
        let prev_channel = self.driver.prefs().channel;
        self.driver.set_prefs(prefs.clone())?;
        self.reconcile_state_after_channel_change(prev_channel, prefs.channel);
        let runtime = self.driver.dirs().runtime.clone();
        notify_peer_ota_changed_async(runtime.clone(), "zenpie-tray");
        notify_peer_ota_changed_async(runtime, "zenpie-gui");
        Ok(())
    }

    pub fn adopt_prefs(&mut self, prefs: UpdatePreferences) {
        let prev_channel = self.driver.prefs().channel;
        let next_channel = prefs.channel;
        self.driver.adopt_prefs(prefs);
        self.reconcile_state_after_channel_change(prev_channel, next_channel);
    }

    fn reconcile_state_after_channel_change(&mut self, prev: UpdateChannel, next: UpdateChannel) {
        if prev == next {
            return;
        }
        if !next.allows_prereleases() {
            let ready_is_prerelease = match &self.state {
                UpdateState::Ready(prep) => {
                    SemVer::parse(&prep.version).is_some_and(|v| v.is_prerelease())
                }
                UpdateState::Downloading { version } => {
                    SemVer::parse(version).is_some_and(|v| v.is_prerelease())
                }
                _ => false,
            };
            if ready_is_prerelease {
                self.state = UpdateState::Idle;
                self.last_offer_notes = None;
            }
        }
        if matches!(
            self.state,
            UpdateState::Available(_) | UpdateState::UpToDate | UpdateState::Failed(_)
        ) {
            self.state = UpdateState::Idle;
            self.last_offer_notes = None;
        }
    }

    pub fn topbar_hint(&self) -> Option<String> {
        if self.driver.external_manager().is_some() {
            return None;
        }
        match &self.state {
            UpdateState::Available(offer) => Some(if offer.is_prerelease {
                format!("预发布可用 v{}", offer.version)
            } else {
                format!("更新可用 v{}", offer.version)
            }),
            UpdateState::Downloading { version } => {
                if let Some((done, Some(total))) = self.download_progress()
                    && total > 0
                {
                    let pct = done.saturating_mul(100) / total;
                    return Some(format!("正在下载 v{version} ({pct}%)"));
                }
                Some(format!("正在下载 v{version}…"))
            }
            UpdateState::Ready(_) => Some("重启以更新".into()),
            UpdateState::Idle
            | UpdateState::Checking
            | UpdateState::UpToDate
            | UpdateState::Failed(_) => None,
        }
    }

    pub fn startup_reconcile(
        data_dir: &Path,
        current_version: &str,
        current_exe: &Path,
    ) -> PendingUpdate {
        let current_exe = zenpie_x::ota::resolve_main_app_exe(current_exe);
        let current_exe = current_exe.as_path();
        let _ = PendingHealth::confirm_healthy(data_dir, current_version);
        let _ = cleanup_stale_stages(&std::env::temp_dir());
        cleanup_previous_binaries(data_dir, std::slice::from_ref(&current_exe.to_path_buf()));
        if detect_external_package_manager(current_exe).is_some() {
            return PendingUpdate::None;
        }
        reconcile_pending_update(data_dir, current_version, |manifest_path, manifest| {
            let mut updated = manifest.clone();
            let relaunch = tray_relaunch_args(data_dir.parent());
            let refs: Vec<&str> = relaunch.iter().map(String::as_str).collect();
            ensure_relaunch_args(manifest_path, &mut updated, &refs)?;

            let runtime_dir = data_dir.parent().map(|p| p.join("run"));
            if let Some(rt) = runtime_dir.as_deref() {
                drain_local_daemon_blocking(rt, Some(current_exe), DEFAULT_STOP_TIMEOUT);
            }
            let armed = spawn_apply_helper(
                data_dir,
                runtime_dir.as_deref(),
                manifest_path,
                current_exe,
                &[std::process::id()],
                true,
                true,
            )?;
            armed.keep_until_exit();
            Ok(())
        })
    }

    pub async fn check_cached(&mut self, force: bool) -> &UpdateState {
        let Ok(Some((client, config, cache_path))) = self.begin_background_check() else {
            return &self.state;
        };
        let res = check_latest_cached(&client, &config, &cache_path, force).await;
        self.apply_check_result_with_manual(res, force)
    }

    pub async fn check(&mut self) -> &UpdateState {
        let Ok(Some((client, config, _))) = self.begin_background_check() else {
            return &self.state;
        };
        let res = check_latest(&client, &config).await;
        self.apply_check_result_with_manual(res, true)
    }

    pub async fn download_and_stage_with_progress<F>(
        &mut self,
        offer: ReleaseOffer,
        manual: bool,
        on_progress: F,
    ) -> Result<&PreparedUpdate, OtaError>
    where
        F: Fn(u64, Option<u64>) + Send + Sync + 'static,
    {
        self.last_offer_notes = Some((
            offer.version.clone(),
            offer.release_notes.clone(),
            offer.notes_url.clone(),
        ));
        if self.should_skip_auto_download(&offer, manual)
            && let Some(existing) = self.driver.verify_staged()
        {
            return self.mark_staged(existing);
        }
        let (client, _, _, _) = self.begin_background_download(offer.version.clone())?;
        let prepared = match self
            .driver
            .download_and_stage_with_progress(&client, &offer, manual, on_progress)
            .await
        {
            Ok(p) => p,
            Err(e) => {
                self.state = UpdateState::Failed(e.to_string());
                return Err(e);
            }
        };
        self.mark_staged(prepared)
    }

    pub async fn download_and_stage(
        &mut self,
        offer: ReleaseOffer,
        manual: bool,
    ) -> Result<&PreparedUpdate, OtaError> {
        self.download_and_stage_with_progress(offer, manual, |_, _| {})
            .await
    }

    pub async fn restart_to_apply(
        &mut self,
        daemon: Option<DaemonCtl>,
    ) -> Result<ArmedReplacer, OtaError> {
        let strings = desktop_relaunch_args(self.driver.dirs(), "--gui");
        let refs: Vec<&str> = strings.iter().map(String::as_str).collect();
        self.restart_to_apply_with_args(daemon, &refs).await
    }

    pub async fn restart_to_tray_apply(
        &mut self,
        daemon: Option<DaemonCtl>,
    ) -> Result<ArmedReplacer, OtaError> {
        let strings = desktop_relaunch_args(self.driver.dirs(), "--tray");
        let refs: Vec<&str> = strings.iter().map(String::as_str).collect();
        self.restart_to_apply_with_args(daemon, &refs).await
    }

    async fn restart_to_apply_with_args(
        &mut self,
        daemon: Option<DaemonCtl>,
        relaunch_args: &[&str],
    ) -> Result<ArmedReplacer, OtaError> {
        if let Some(mgr) = self.driver.refresh_external_manager_phase() {
            return Err(OtaError::ManagedExternally {
                manager: mgr.display_name().to_string(),
                command: mgr.upgrade_command().to_string(),
            });
        }
        let Some(verified) = self.driver.verify_staged() else {
            self.state = UpdateState::Idle;
            return Err(OtaError::InvalidManifest(
                "尚未下载就绪或暂存文件校验失败，无法重启更新".into(),
            ));
        };
        self.state = UpdateState::Ready(verified);

        let (manifest_path, version) = match &mut self.state {
            UpdateState::Ready(p) => {
                ensure_manifest_target_writable(&p.manifest)?;
                ensure_relaunch_args(&p.manifest_path, &mut p.manifest, relaunch_args)?;
                (p.manifest_path.clone(), p.version.clone())
            }
            _ => unreachable!(),
        };

        self.driver.status_mut().previous_version =
            Some(self.driver.config().current_version.clone());
        self.driver.status_mut().phase = OtaPhase::Applying { version };
        let _ = self.driver.status().save(&self.driver.dirs().data);

        if let Some(ctl) = daemon {
            ctl.stop_for_update()
                .await
                .map_err(|e| OtaError::Replace(format!("停止本地服务失败：{e}")))?;
        } else {
            stop_running_daemon(
                &self.driver.dirs().runtime,
                Some(self.driver.current_exe()),
                DEFAULT_STOP_TIMEOUT,
            )
            .await
            .map_err(|e| OtaError::Replace(format!("停止本地服务失败：{e}")))?;
        }

        spawn_apply_helper(
            &self.driver.dirs().data,
            Some(&self.driver.dirs().runtime),
            &manifest_path,
            self.driver.current_exe(),
            &[std::process::id()],
            true,
            true,
        )
    }

    pub fn auto_disabled() -> bool {
        is_update_disabled()
    }
}

fn desktop_relaunch_args(dirs: &Dirs, mode_flag: &str) -> Vec<String> {
    let mut out = vec![mode_flag.to_string()];
    let root = dirs.root_dir();
    if !is_default_home_root(&root) {
        out.push("--home".to_string());
        out.push(root.to_string_lossy().into_owned());
    }
    out
}

fn tray_relaunch_args(data_dir_parent: Option<&Path>) -> Vec<String> {
    let root = data_dir_parent
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(".zenpie"));
    if is_default_home_root(&root) {
        vec!["--tray".to_string()]
    } else {
        vec![
            "--tray".to_string(),
            "--home".to_string(),
            root.to_string_lossy().into_owned(),
        ]
    }
}

fn is_default_home_root(root: &Path) -> bool {
    zenpie_x::dirs::home_dir()
        .map(|h| h.join(".zenpie"))
        .as_deref()
        == Some(root)
}

pub fn ensure_relaunch_args(
    manifest_path: &Path,
    manifest: &mut zenpie_x::ota::PendingManifest,
    args: &[&str],
) -> Result<(), OtaError> {
    let expected: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    if manifest.relaunch_args == expected {
        return Ok(());
    }
    manifest.relaunch_args = expected;
    let bytes = zenpie_x::json::to_vec_pretty(manifest)
        .map_err(|e| OtaError::InvalidManifest(format!("序列化更新清单失败：{e}")))?;
    zenpie_x::atomic_write(manifest_path, &bytes)
        .map_err(|e| OtaError::Io(format!("写回 manifest.json 重启参数失败：{e}")))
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

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use zenpie_x::ota::{PendingAppBundle, PendingBinary, PendingManifest};

    use super::*;

    #[test]
    fn macos_bundle_probes_parent_dir_in_download_and_mark_staged() {
        let dir = std::env::temp_dir().join(format!(
            "zenpie-desktop-updater-probe-{}",
            zenpie_x::unique_stamp()
        ));
        let app = dir.join("ZenPie.app");
        let macos = app.join("Contents").join("MacOS");
        let data_dir = dir.join("home").join("data");
        std::fs::create_dir_all(&macos).expect("create bundle dirs");
        std::fs::create_dir_all(&data_dir).expect("create data dir");
        let exe = macos.join("zenpie");
        std::fs::write(&exe, b"").expect("create dummy exe");
        std::fs::write(app.join("Contents").join("Info.plist"), b"<plist/>").expect("write plist");

        let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.2.5");
        cfg.prefer_macos_dmg = true;
        let mut updater = DesktopUpdater::new(cfg, data_dir.clone(), exe.clone()).expect("updater");

        std::fs::set_permissions(&macos, std::fs::Permissions::from_mode(0o555))
            .expect("lock Contents/MacOS read-only");
        let begin_res = updater.begin_background_download("0.2.6".into());
        let prepared = PreparedUpdate {
            version: "0.2.6".into(),
            manifest_path: data_dir.join("update").join("manifest.json"),
            manifest: PendingManifest {
                version: "0.2.6".into(),
                family: AssetFamily::Zenpie,
                entries: vec![PendingBinary {
                    name: "zenpie".into(),
                    pending_file: "ZenPie.app.pending/Contents/MacOS/zenpie".into(),
                    target_path: exe.clone(),
                    sha256: "0".repeat(64),
                }],
                app_bundle: Some(PendingAppBundle {
                    pending_dir: "ZenPie.app.pending".into(),
                    target_bundle: app.clone(),
                }),
                relaunch_target: Some(exe),
                relaunch_args: vec![],
                release_notes: None,
                notes_url: None,
            },
        };
        let stage_res = updater.mark_staged(prepared).map(|p| p.version.clone());
        std::fs::set_permissions(&macos, std::fs::Permissions::from_mode(0o755))
            .expect("restore Contents/MacOS permissions");

        let (_, _, _, target_dir) =
            begin_res.expect("begin_background_download should probe bundle parent dir");
        assert_eq!(target_dir, macos);
        assert_eq!(
            stage_res.expect("mark_staged should probe bundle parent dir"),
            "0.2.6"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
