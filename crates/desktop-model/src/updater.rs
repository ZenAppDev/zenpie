#[cfg(test)]
mod tests;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::{ArmedReplacer, arm_replacer, ensure_target_writable, is_pid_alive};
use zenpie_x::ota::{
    AssetFamily, HttpClient, MAX_AUTO_APPLY_FAILURES, OtaConfig, OtaError, PendingUpdate,
    PreparedUpdate, ReleaseOffer, UpdateChannel, UpdateState, auto_apply_backoff, check_latest,
    check_latest_cached, cleanup_previous_binaries, cleanup_stale_stages, download_and_stage,
    http_client_with_network_config, is_update_disabled, reconcile_pending_update,
};
pub use zenpie_x::ota::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, IdleAutoUpdateCheck, IdleAutoUpdateGuard, UpdatePreferences,
    should_auto_apply_when_idle,
};

pub fn auto_update_backoff_deadline(guard: &IdleAutoUpdateGuard) -> Option<tokio::time::Instant> {
    if guard.is_paused_non_retryable() || guard.consecutive_failures() >= MAX_AUTO_APPLY_FAILURES {
        return None;
    }
    let delay = auto_apply_backoff(guard.consecutive_failures());
    (!delay.is_zero()).then(|| tokio::time::Instant::now() + delay)
}
use zenpie_x::proxy::{NetworkConfig, load_network_config};

use crate::daemonctl::{
    DEFAULT_STOP_TIMEOUT, DaemonCtl, stop_local_daemon_blocking, stop_running_daemon,
};

const SHARED_UP_TO_DATE_TTL_SECS: u64 = 10 * 60;

static OTA_APPLY_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

pub static OTA_APPLY_TEST_GUARD: Mutex<()> = Mutex::new(());

#[derive(Debug)]
pub struct OtaApplyLock {
    lock_path: PathBuf,
    release_on_drop: bool,
}

impl OtaApplyLock {
    pub fn try_acquire(update_dir: &Path) -> Option<Self> {
        if OTA_APPLY_IN_PROGRESS.swap(true, Ordering::AcqRel) {
            return None;
        }
        match Self::acquire_lock_file(update_dir) {
            Some(lock_path) => Some(Self {
                lock_path,
                release_on_drop: true,
            }),
            None => {
                OTA_APPLY_IN_PROGRESS.store(false, Ordering::Release);
                None
            }
        }
    }

    fn acquire_lock_file(update_dir: &Path) -> Option<PathBuf> {
        std::fs::create_dir_all(update_dir).ok()?;
        let lock_path = update_dir.join("ota-apply.lock");
        for _ in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    if file
                        .write_all(std::process::id().to_string().as_bytes())
                        .is_err()
                    {
                        let _ = std::fs::remove_file(&lock_path);
                        return None;
                    }
                    let _ = file.sync_data();
                    return Some(lock_path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let pid = std::fs::read_to_string(&lock_path)
                        .ok()
                        .and_then(|s| s.trim().parse::<u32>().ok());
                    let stale = match pid {
                        Some(pid) => pid != std::process::id() && !is_pid_alive(pid),
                        None => std::fs::metadata(&lock_path)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.elapsed().ok())
                            .is_some_and(|age| age.as_secs() >= 30),
                    };
                    if !stale || std::fs::remove_file(&lock_path).is_err() {
                        return None;
                    }
                }
                Err(_) => return None,
            }
        }
        None
    }

    pub fn keep_until_exit(mut self) {
        self.release_on_drop = false;
    }
}

impl Drop for OtaApplyLock {
    fn drop(&mut self) {
        if self.release_on_drop {
            let _ = std::fs::remove_file(&self.lock_path);
            OTA_APPLY_IN_PROGRESS.store(false, Ordering::Release);
        }
    }
}

pub fn is_ota_apply_in_progress() -> bool {
    OTA_APPLY_IN_PROGRESS.load(Ordering::Acquire)
}

#[derive(Debug, Clone)]
enum SharedOtaState {
    Available(ReleaseOffer),
    UpToDate,
}

#[derive(Debug, Clone)]
struct SharedOtaEntry {
    api_base: String,
    current_version: String,
    channel: UpdateChannel,
    checked_at: u64,
    state: SharedOtaState,
}

static SHARED_OTA_CHECK: OnceLock<Mutex<Option<SharedOtaEntry>>> = OnceLock::new();

fn shared_ota_slot() -> &'static Mutex<Option<SharedOtaEntry>> {
    SHARED_OTA_CHECK.get_or_init(|| Mutex::new(None))
}

fn record_shared_ota(
    api_base: &str,
    current_version: &str,
    channel: UpdateChannel,
    state: SharedOtaState,
) {
    let mut guard = shared_ota_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *guard = Some(SharedOtaEntry {
        api_base: api_base.to_string(),
        current_version: current_version.to_string(),
        channel,
        checked_at: zenpie_x::now_unix_secs(),
        state,
    });
}

fn clear_shared_ota() {
    let mut guard = shared_ota_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *guard = None;
}

fn read_shared_ota(
    api_base: &str,
    current_version: &str,
    channel: UpdateChannel,
) -> Option<SharedOtaState> {
    let guard = shared_ota_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let entry = guard.as_ref()?;
    if entry.api_base != api_base
        || entry.current_version != current_version
        || entry.channel != channel
    {
        return None;
    }
    match &entry.state {
        SharedOtaState::Available(offer) => {
            if offer.is_prerelease && !channel.allows_prereleases() {
                return None;
            }
            let cur = zenpie_x::ota::SemVer::parse(current_version)?;
            let target = zenpie_x::ota::SemVer::parse(&offer.version)?;
            (target > cur).then(|| SharedOtaState::Available(offer.clone()))
        }
        SharedOtaState::UpToDate => {
            let age = zenpie_x::now_unix_secs().saturating_sub(entry.checked_at);
            (age < SHARED_UP_TO_DATE_TTL_SECS).then_some(SharedOtaState::UpToDate)
        }
    }
}

#[derive(Debug)]
pub struct DesktopUpdater {
    config: OtaConfig,
    dirs: Dirs,
    current_exe: PathBuf,
    client: HttpClient,
    prefs: UpdatePreferences,
    state: UpdateState,

    last_offer_notes: Option<(String, Option<String>, Option<String>)>,
    applied_notice: Option<String>,
    armed_background: Option<ArmedReplacer>,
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
        mut config: OtaConfig,
        dirs: Dirs,
        current_exe: PathBuf,
    ) -> Result<Self, OtaError> {
        let prefs = UpdatePreferences::load_from_dirs(&dirs);
        config.channel = prefs.channel;
        let client = Self::build_http_client(&dirs).or_else(|err| {
            tracing::warn!("初始化 OTA HTTP 客户端读取 network.toml 失败，回退默认系统代理：{err}");
            http_client_with_network_config(&[], &NetworkConfig::default())
        })?;
        Ok(Self {
            config,
            dirs,
            current_exe,
            client,
            prefs,
            state: UpdateState::Idle,
            last_offer_notes: None,
            applied_notice: None,
            armed_background: None,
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

    fn last_offer_entry(&self, version: &str) -> Option<&(String, Option<String>, Option<String>)> {
        self.last_offer_notes
            .as_ref()
            .filter(|(ver, _, _)| ver == version)
    }

    pub fn active_release_notes(&self) -> Option<&str> {
        match &self.state {
            UpdateState::Available(offer) => offer.release_notes.as_deref(),
            UpdateState::Ready(prep) => prep.manifest.release_notes.as_deref().or_else(|| {
                self.last_offer_entry(&prep.version)
                    .and_then(|(_, notes, _)| notes.as_deref())
            }),
            UpdateState::Downloading { version } => self
                .last_offer_entry(version)
                .and_then(|(_, notes, _)| notes.as_deref()),
            _ => None,
        }
    }

    pub fn active_notes_url(&self) -> Option<&str> {
        match &self.state {
            UpdateState::Available(offer) => offer.notes_url.as_deref(),
            UpdateState::Ready(prep) => prep.manifest.notes_url.as_deref().or_else(|| {
                self.last_offer_entry(&prep.version)
                    .and_then(|(_, _, url)| url.as_deref())
            }),
            UpdateState::Downloading { version } => self
                .last_offer_entry(version)
                .and_then(|(_, _, url)| url.as_deref()),
            _ => None,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.state, UpdateState::Ready(_))
    }

    pub fn refresh_http_client(&mut self) -> Result<&HttpClient, OtaError> {
        let client = Self::build_http_client(&self.dirs)?;
        self.client = client;
        Ok(&self.client)
    }

    pub fn background_check_params(&self) -> (HttpClient, OtaConfig, PathBuf) {
        (
            self.client.clone(),
            self.config.clone(),
            self.dirs.ota_cache_path(),
        )
    }

    pub fn begin_background_check(
        &mut self,
    ) -> Result<Option<(HttpClient, OtaConfig, PathBuf)>, OtaError> {
        if self.state.is_busy_or_ready() {
            return Ok(None);
        }
        if let Err(e) = self.refresh_http_client() {
            self.state = UpdateState::Failed(e.to_string());
            return Err(e);
        }
        self.state = UpdateState::Checking;
        Ok(Some(self.background_check_params()))
    }

    pub fn apply_check_result(
        &mut self,
        result: Result<Option<ReleaseOffer>, OtaError>,
    ) -> &UpdateState {
        if matches!(
            self.state,
            UpdateState::Downloading { .. } | UpdateState::Ready(_)
        ) {
            return &self.state;
        }
        match result {
            Ok(Some(offer)) => {
                record_shared_ota(
                    &self.config.api_base,
                    &self.config.current_version,
                    self.config.channel,
                    SharedOtaState::Available(offer.clone()),
                );
                self.last_offer_notes = Some((
                    offer.version.clone(),
                    offer.release_notes.clone(),
                    offer.notes_url.clone(),
                ));
                self.state = UpdateState::Available(offer);
            }
            Ok(None) => {
                record_shared_ota(
                    &self.config.api_base,
                    &self.config.current_version,
                    self.config.channel,
                    SharedOtaState::UpToDate,
                );
                self.state = UpdateState::UpToDate;
            }
            Err(e) => {
                self.state = UpdateState::Failed(e.to_string());
            }
        }
        &self.state
    }

    pub fn seed_offer(&mut self, offer: ReleaseOffer) -> bool {
        if !matches!(self.state, UpdateState::Idle) {
            return false;
        }
        let Some(cur) = zenpie_x::ota::SemVer::parse(&self.config.current_version) else {
            return false;
        };
        let Some(target) = zenpie_x::ota::SemVer::parse(&offer.version) else {
            return false;
        };
        if target <= cur {
            return false;
        }
        if offer.is_prerelease && !self.config.channel.allows_prereleases() {
            return false;
        }
        record_shared_ota(
            &self.config.api_base,
            &self.config.current_version,
            self.config.channel,
            SharedOtaState::Available(offer.clone()),
        );
        self.last_offer_notes = Some((
            offer.version.clone(),
            offer.release_notes.clone(),
            offer.notes_url.clone(),
        ));
        self.state = UpdateState::Available(offer);
        true
    }

    pub fn load_staged_prepared(&self) -> Option<PreparedUpdate> {
        let update_dir = self.dirs.data.join("update");
        let manifest_path = update_dir.join("manifest.json");
        let raw = std::fs::read(&manifest_path).ok()?;
        let manifest: zenpie_x::ota::PendingManifest = serde_json::from_slice(&raw).ok()?;
        let cur = zenpie_x::ota::SemVer::parse(&self.config.current_version)?;
        let target = zenpie_x::ota::SemVer::parse(&manifest.version)?;
        if target <= cur || manifest.entries.is_empty() {
            return None;
        }
        if !manifest
            .entries
            .iter()
            .all(|e| update_dir.join(&e.pending_file).is_file())
        {
            return None;
        }
        Some(PreparedUpdate {
            version: manifest.version.clone(),
            manifest_path,
            manifest,
        })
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

    pub fn hydrate_from_shared_or_staged(&mut self) -> bool {
        if !matches!(self.state, UpdateState::Idle) {
            return true;
        }
        if let Some(prepared) = self.load_staged_prepared() {
            self.state = UpdateState::Ready(prepared);
            return true;
        }
        match read_shared_ota(
            &self.config.api_base,
            &self.config.current_version,
            self.config.channel,
        ) {
            Some(SharedOtaState::Available(offer)) => {
                self.last_offer_notes = Some((
                    offer.version.clone(),
                    offer.release_notes.clone(),
                    offer.notes_url.clone(),
                ));
                self.state = UpdateState::Available(offer);
                true
            }
            Some(SharedOtaState::UpToDate) => {
                self.state = UpdateState::UpToDate;
                true
            }
            None => false,
        }
    }

    pub fn begin_background_download(
        &mut self,
        version: String,
    ) -> Result<(HttpClient, OtaConfig, PathBuf, PathBuf), OtaError> {
        let target_dir = self
            .current_exe
            .parent()
            .ok_or_else(|| OtaError::Io("无法确定当前安装目录".into()))?
            .to_path_buf();
        if let Err(e) = ensure_target_writable(&target_dir) {
            self.state = UpdateState::Failed(e.to_string());
            return Err(e);
        }
        if let Err(e) = self.refresh_http_client() {
            self.state = UpdateState::Failed(e.to_string());
            return Err(e);
        }
        self.state = UpdateState::Downloading { version };
        Ok((
            self.client.clone(),
            self.config.clone(),
            self.dirs.data.clone(),
            target_dir,
        ))
    }

    pub fn arm_staged(&mut self, prepared: PreparedUpdate) -> Result<&PreparedUpdate, OtaError> {
        if let Some(old) = self.armed_background.take() {
            old.cancel();
        }
        let armed = match arm_replacer(
            &self.dirs.data,
            &prepared.manifest_path,
            &self.current_exe,
            false,
        ) {
            Ok(a) => a,
            Err(e) => {
                self.state = UpdateState::Failed(e.to_string());
                return Err(e);
            }
        };
        self.armed_background = Some(armed);
        self.state = UpdateState::Ready(prepared);
        match &self.state {
            UpdateState::Ready(p) => Ok(p),
            _ => unreachable!(),
        }
    }

    pub fn apply_stage_error(&mut self, err: &OtaError) {
        self.state = UpdateState::Failed(err.to_string());
    }

    pub fn cancel_armed_background(&mut self) {
        if let Some(old) = self.armed_background.take() {
            old.cancel();
        }
    }

    pub fn keep_armed_until_exit(&mut self) {
        if let Some(armed) = self.armed_background.take() {
            armed.keep_until_exit();
        }
    }

    pub fn prefs(&self) -> &UpdatePreferences {
        &self.prefs
    }

    pub fn set_prefs(&mut self, prefs: UpdatePreferences) -> Result<(), OtaError> {
        prefs.save(&self.dirs.config)?;
        self.adopt_prefs(prefs);
        Ok(())
    }

    pub fn adopt_prefs(&mut self, prefs: UpdatePreferences) {
        let channel_changed = self.prefs.channel != prefs.channel;
        self.prefs = prefs;
        self.config.channel = self.prefs.channel;
        if channel_changed {
            clear_shared_ota();
            if matches!(
                self.state,
                UpdateState::Available(_) | UpdateState::UpToDate | UpdateState::Failed(_)
            ) {
                self.state = UpdateState::Idle;
            }
        }
    }

    pub fn applied_notice(&self) -> Option<&str> {
        self.applied_notice.as_deref()
    }

    pub fn topbar_hint(&self) -> Option<String> {
        if let Some(ver) = &self.applied_notice {
            return Some(format!("已更新到 v{ver}"));
        }
        match &self.state {
            UpdateState::Available(offer) => Some(if offer.is_prerelease {
                format!("预发布可用 v{}", offer.version)
            } else {
                format!("更新可用 v{}", offer.version)
            }),
            UpdateState::Downloading { version } => Some(format!("正在下载 v{version}…")),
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
        let _ = cleanup_stale_stages(&std::env::temp_dir());
        cleanup_previous_binaries(data_dir, std::slice::from_ref(&current_exe.to_path_buf()));
        reconcile_pending_update(data_dir, current_version, |manifest_path, manifest| {
            let mut updated = manifest.clone();
            let relaunch = tray_relaunch_args(data_dir.parent());
            let refs: Vec<&str> = relaunch.iter().map(String::as_str).collect();
            ensure_relaunch_args(manifest_path, &mut updated, &refs)?;

            if let Some(runtime_dir) = data_dir.parent().map(|p| p.join("run")) {
                drain_local_daemon_blocking(&runtime_dir, Some(current_exe), DEFAULT_STOP_TIMEOUT);
            }
            let armed = arm_replacer(data_dir, manifest_path, current_exe, true)?;

            armed.keep_until_exit();
            Ok(())
        })
    }

    pub async fn check_cached(&mut self, force: bool) -> &UpdateState {
        let Ok(Some((client, config, cache_path))) = self.begin_background_check() else {
            return &self.state;
        };
        let res = check_latest_cached(&client, &config, &cache_path, force).await;
        self.apply_check_result(res)
    }

    pub async fn check(&mut self) -> &UpdateState {
        let Ok(Some((client, config, _))) = self.begin_background_check() else {
            return &self.state;
        };
        let res = check_latest(&client, &config).await;
        self.apply_check_result(res)
    }

    pub async fn download_and_arm(
        &mut self,
        offer: ReleaseOffer,
    ) -> Result<&PreparedUpdate, OtaError> {
        self.last_offer_notes = Some((
            offer.version.clone(),
            offer.release_notes.clone(),
            offer.notes_url.clone(),
        ));
        let (client, config, data_dir, target_dir) =
            self.begin_background_download(offer.version.clone())?;
        let prepared =
            match download_and_stage(&client, &config, &offer, &data_dir, &target_dir).await {
                Ok(p) => p,
                Err(e) => {
                    self.state = UpdateState::Failed(e.to_string());
                    return Err(e);
                }
            };
        self.arm_staged(prepared)
    }

    pub async fn restart_to_apply(
        &mut self,
        daemon: Option<DaemonCtl>,
    ) -> Result<ArmedReplacer, OtaError> {
        let strings = desktop_relaunch_args(&self.dirs, "--gui");
        let refs: Vec<&str> = strings.iter().map(String::as_str).collect();
        self.restart_to_apply_with_args(daemon, &refs).await
    }

    pub async fn restart_to_tray_apply(
        &mut self,
        daemon: Option<DaemonCtl>,
    ) -> Result<ArmedReplacer, OtaError> {
        let strings = desktop_relaunch_args(&self.dirs, "--tray");
        let refs: Vec<&str> = strings.iter().map(String::as_str).collect();
        self.restart_to_apply_with_args(daemon, &refs).await
    }

    async fn restart_to_apply_with_args(
        &mut self,
        daemon: Option<DaemonCtl>,
        relaunch_args: &[&str],
    ) -> Result<ArmedReplacer, OtaError> {
        let manifest_path = match &mut self.state {
            UpdateState::Ready(p) => {
                if let Some(first) = p.manifest.entries.first()
                    && let Some(dir) = first.target_path.parent()
                {
                    ensure_target_writable(dir)?;
                }
                ensure_relaunch_args(&p.manifest_path, &mut p.manifest, relaunch_args)?;
                p.manifest_path.clone()
            }
            _ => {
                return Err(OtaError::InvalidManifest(
                    "尚未下载就绪，无法重启更新".into(),
                ));
            }
        };
        if let Some(ctl) = daemon {
            ctl.stop_for_update()
                .await
                .map_err(|e| OtaError::Replace(format!("停止本地服务失败：{e}")))?;
        } else {
            stop_running_daemon(
                &self.dirs.runtime,
                Some(&self.current_exe),
                DEFAULT_STOP_TIMEOUT,
            )
            .await
            .map_err(|e| OtaError::Replace(format!("停止本地服务失败：{e}")))?;
        }

        if let Some(old) = self.armed_background.take() {
            old.cancel();
        }
        arm_replacer(&self.dirs.data, &manifest_path, &self.current_exe, true)
    }

    pub fn auto_disabled() -> bool {
        is_update_disabled()
    }
}

impl Drop for DesktopUpdater {
    fn drop(&mut self) {
        self.cancel_armed_background();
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
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|e| OtaError::InvalidManifest(format!("序列化更新清单失败：{e}")))?;
    zenpie_x::atomic_write(manifest_path, &bytes)
        .map_err(|e| OtaError::Io(format!("写回 manifest.json 重启参数失败：{e}")))
}

pub fn has_pending_update(data_dir: &Path, current_version: &str) -> bool {
    let manifest_path = data_dir.join("update").join("manifest.json");
    let Ok(raw) = std::fs::read(&manifest_path) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_slice::<zenpie_x::ota::PendingManifest>(&raw) else {
        return false;
    };
    let (Some(cur), Some(target)) = (
        zenpie_x::ota::SemVer::parse(current_version),
        zenpie_x::ota::SemVer::parse(&manifest.version),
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
