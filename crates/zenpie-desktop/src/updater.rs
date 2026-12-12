//! 桌面端单二进制 OTA 更新控制器（04-cicd-ota.md §5.1–§5.6）。
//!
//! 纯 Rust、无 GUI 依赖：管理偏好设置、状态机防重入、下载暂存与后台装弹（`relaunch = false`），
//! 以及点击「立即重启更新」时的 `daemonctl` 停止本地服务 + 单二进制 `zenpie` 原子替换装弹（`relaunch = true`，
//! 显式写入 `relaunch_args = ["--gui"]`）。

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::{ArmedReplacer, arm_replacer, ensure_target_writable};
use zenpie_x::ota::{
    AssetFamily, HttpClient, OtaConfig, OtaError, PendingUpdate, PreparedUpdate, ReleaseOffer,
    UpdateChannel, UpdateState, check_latest, check_latest_cached, cleanup_previous_binaries,
    cleanup_stale_stages, download_and_stage, http_client_with_network_config, is_update_disabled,
    reconcile_pending_update,
};
use zenpie_x::proxy::{NetworkConfig, load_network_config};

use crate::daemonctl::{
    DEFAULT_STOP_TIMEOUT, DaemonCtl, stop_local_daemon_blocking, stop_running_daemon,
};

const PREFS_FILE: &str = "update-prefs.json";
/// 进程内共享「已是最新」检查结果的有效期（秒），避免托盘刚检查完打开主窗口又重复拉网。
const SHARED_UP_TO_DATE_TTL_SECS: u64 = 10 * 60;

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

/// 设置页可控的更新偏好（04-cicd-ota.md §5.6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreferences {
    /// 启动与每日检查更新（仅只读 HTTPS，零遥测）。
    #[serde(default = "yes")]
    pub auto_check: bool,
    /// 自动后台下载已校验更新包（默认关闭，遵循「默认不越界」）。
    #[serde(default)]
    pub auto_download: bool,
    /// 自动更新未锁定且无需新增权限的常规插件（默认关闭；遵循 ADR-0013，涉及新增权限或切换本地原生插件时绝不自动应用）。
    #[serde(default)]
    pub auto_update_plugins: bool,
    /// 软件更新通道（默认稳定版；显式开启后接收 `-rc.N` 预发布候选版）。
    #[serde(default)]
    pub channel: UpdateChannel,
}

fn yes() -> bool {
    true
}

impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            auto_update_plugins: false,
            channel: UpdateChannel::Stable,
        }
    }
}

impl UpdatePreferences {
    /// 从 `<dir>/update-prefs.json` 读取（损坏时备份 `.corrupt.<ts>` 并回退默认值）。
    pub fn load(dir: &Path) -> Self {
        let (prefs, _) = zenpie_x::load_json_or_quarantine::<Self>(&dir.join(PREFS_FILE));
        prefs
    }

    /// 从 `<config>/update-prefs.json` 读取（损坏时备份 `.corrupt.<ts>` 并回退默认值）。
    pub fn load_from_dirs(dirs: &Dirs) -> Self {
        let (prefs, _) = zenpie_x::load_json_or_quarantine::<Self>(&dirs.update_prefs_path());
        prefs
    }

    /// 原子保存偏好。
    pub fn save(&self, dir: &Path) -> Result<(), OtaError> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| OtaError::Io(e.to_string()))?;
        zenpie_x::atomic_write(&dir.join(PREFS_FILE), &bytes)
            .map_err(|e| OtaError::Io(e.to_string()))
    }
}

/// 桌面端 OTA 控制器。
#[derive(Debug)]
pub struct DesktopUpdater {
    config: OtaConfig,
    dirs: Dirs,
    current_exe: PathBuf,
    client: HttpClient,
    prefs: UpdatePreferences,
    state: UpdateState,
    applied_notice: Option<String>,
    armed_background: Option<ArmedReplacer>,
    channel_generation: u64,
}

impl DesktopUpdater {
    /// 构建控制器（兼容只传 `data_dir` 的调用方）。
    pub fn new(
        config: OtaConfig,
        data_dir: PathBuf,
        current_exe: PathBuf,
    ) -> Result<Self, OtaError> {
        let dirs = if data_dir.file_name().and_then(|n| n.to_str()) == Some("data")
            && let Some(parent) = data_dir.parent()
        {
            Dirs::under(parent)
        } else {
            Dirs {
                config: data_dir.clone(),
                state: data_dir.clone(),
                cache: data_dir.join("cache"),
                logs: data_dir.join("logs"),
                runtime: data_dir.join("run"),
                data: data_dir,
            }
        };
        Self::new_with_dirs(config, dirs, current_exe)
    }

    fn build_http_client(dirs: &Dirs) -> Result<HttpClient, OtaError> {
        let net_cfg = load_network_config(dirs)
            .map_err(|e| OtaError::Http(format!("读取网络代理配置失败：{e}")))?;
        http_client_with_network_config(&[], &net_cfg)
    }

    /// 使用完整 `~/.zenpie/` 目录布局构建控制器（偏好写 `config/`，缓存写 `cache/`，暂存写 `data/update/`）。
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
            applied_notice: None,
            armed_background: None,
            channel_generation: 0,
        })
    }

    /// 每次切换发布通道时递增的代际号，用于丢弃迟到的旧通道检查与下载回包。
    pub fn channel_generation(&self) -> u64 {
        self.channel_generation
    }

    /// 官方默认配置。
    pub fn for_current_process(data_dir: PathBuf) -> Result<Self, OtaError> {
        let exe = std::env::current_exe().map_err(|e| OtaError::Io(e.to_string()))?;
        Self::new(
            OtaConfig::official(AssetFamily::Zenpie, env!("CARGO_PKG_VERSION")),
            data_dir,
            exe,
        )
    }

    /// 官方默认配置（完整 `Dirs`）。
    pub fn for_current_process_dirs(dirs: Dirs) -> Result<Self, OtaError> {
        let exe = std::env::current_exe().map_err(|e| OtaError::Io(e.to_string()))?;
        Self::new_with_dirs(
            OtaConfig::official(AssetFamily::Zenpie, env!("CARGO_PKG_VERSION")),
            dirs,
            exe,
        )
    }

    /// 当前更新状态。
    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    /// 是否已有校验完成的更新等待应用。
    pub fn is_ready(&self) -> bool {
        matches!(self.state, UpdateState::Ready(_))
    }

    /// 重新从 `<config>/network.toml` 加载代理配置并重建 HTTP 客户端，
    /// 使新保存的网络代理无需重启桌面端即刻在检查与下载更新时生效。
    pub fn refresh_http_client(&mut self) -> Result<&HttpClient, OtaError> {
        let client = Self::build_http_client(&self.dirs)?;
        self.client = client;
        Ok(&self.client)
    }

    /// 获取供后台异步检查复用的只读参数（避免构造丢弃态 `DesktopUpdater` 导致主状态机失步）。
    pub fn background_check_params(&self) -> (HttpClient, OtaConfig, PathBuf) {
        (
            self.client.clone(),
            self.config.clone(),
            self.dirs.ota_cache_path(),
        )
    }

    /// 刷新网络代理配置并切换至 `Checking` 状态，返回供后台异步检查复用的参数。
    ///
    /// 防重入：若已处于 `Checking` / `Downloading` / `Ready` 则返回 `Ok(None)`。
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

    /// 合并后台异步检查结果到唯一权威状态机（处于 `Downloading`/`Ready` 时忽略旧检查结果）。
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
                if offer.is_prerelease && !self.config.channel.allows_prereleases() {
                    if matches!(self.state, UpdateState::Checking) {
                        self.state = UpdateState::Idle;
                    }
                    return &self.state;
                }
                record_shared_ota(
                    &self.config.api_base,
                    &self.config.current_version,
                    self.config.channel,
                    SharedOtaState::Available(offer.clone()),
                );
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

    /// 显式向当前控制器注入已知的 `ReleaseOffer`（仅在 `Idle` 且目标版本更新时生效），
    /// 并同步更新进程内共享记录，供托盘与主窗口之间无缝衔接。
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
        self.state = UpdateState::Available(offer);
        true
    }

    /// 从磁盘 `<data>/update/manifest.json` 读取已校验暂存且版本更新的更新包元数据（纯本地零网络）。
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
        if manifest.version.contains('-') && !self.config.channel.allows_prereleases() {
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

    /// 在窗口会话初始化时回填已有暂存更新或进程内共享检查结果（如托盘已发现的新版本），
    /// 返回 `true` 表示状态机已就绪，调用方可跳过冗余的启动后台重复检查。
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

    /// 校验目标安装目录可写、刷新网络代理并切换至 `Downloading` 状态，返回后台异步下载所需参数。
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

    /// 将已校验落盘的暂存包装弹为后台替换器（`relaunch = false`）并切至 `Ready`。
    ///
    /// 若此前已有后台替换器，先安全终止并清理旧 helper，避免在 Windows 上提前关闭管道误触发旧替换器。
    pub fn arm_staged(
        &mut self,
        mut prepared: PreparedUpdate,
    ) -> Result<&PreparedUpdate, OtaError> {
        ensure_gui_relaunch_args(&prepared.manifest_path, &mut prepared.manifest)?;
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

    /// 记录异步下载/暂存失败并更新状态机（避免停留在 `Downloading` 死锁重试）。
    pub fn apply_stage_error(&mut self, err: &OtaError) {
        self.state = UpdateState::Failed(err.to_string());
    }

    /// 主动取消当前后台替换器（供测试或放弃待应用更新时释放资源）。
    pub fn cancel_armed_background(&mut self) {
        if let Some(old) = self.armed_background.take() {
            old.cancel();
        }
    }

    /// 正常退出前将已装弹的后台替换器交由操作系统在进程真正退出时唤醒，
    /// 防止后台会话线程提前 `Drop` 控制器在窗口关闭前误触发 Windows 替换。
    pub fn keep_armed_until_exit(&mut self) {
        if let Some(armed) = self.armed_background.take() {
            armed.keep_until_exit();
        }
    }

    /// 当前偏好设置。
    pub fn prefs(&self) -> &UpdatePreferences {
        &self.prefs
    }

    /// 修改并持久化偏好设置至 `<config>/update-prefs.json`。
    pub fn set_prefs(&mut self, prefs: UpdatePreferences) -> Result<(), OtaError> {
        let channel_changed = self.prefs.channel != prefs.channel;
        prefs.save(&self.dirs.config)?;
        self.prefs = prefs;
        self.config.channel = self.prefs.channel;
        if channel_changed {
            self.channel_generation = self.channel_generation.wrapping_add(1);
            clear_shared_ota();
            if !self.prefs.channel.allows_prereleases()
                && let UpdateState::Ready(prep) = &self.state
                && prep.version.contains('-')
            {
                let manifest_path = prep.manifest_path.clone();
                self.cancel_armed_background();
                let _ = std::fs::remove_file(&manifest_path);
                self.state = UpdateState::Idle;
            } else if matches!(
                self.state,
                UpdateState::Available(_)
                    | UpdateState::UpToDate
                    | UpdateState::Failed(_)
                    | UpdateState::Checking
                    | UpdateState::Downloading { .. }
            ) {
                self.state = UpdateState::Idle;
            }
        }
        Ok(())
    }

    /// 仅切换发布通道（不覆盖尚未同步到 UI 的其他偏好字段）。
    pub fn set_channel(&mut self, channel: zenpie_x::ota::UpdateChannel) -> Result<(), OtaError> {
        let mut next = self.prefs.clone();
        next.channel = channel;
        self.set_prefs(next)
    }

    /// 一次性「已更新到 vX.Y.Z」通知（读取后可调用 `clear_applied_notice` 清除）。
    pub fn applied_notice(&self) -> Option<&str> {
        self.applied_notice.as_deref()
    }

    /// 清除已展示的一次性更新通知。
    pub fn clear_applied_notice(&mut self) {
        self.applied_notice = None;
    }

    /// 顶栏按需素净提示文案（无更新时返回 `None`，保持完全留白，04-cicd-ota.md §5.6）。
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

    /// 启动期清扫残留 + 对账（04-cicd-ota.md §5.5.4 第 4–5 步）。
    ///
    /// 返回 `PendingUpdate::Armed` 时调用方应立即退出，交由替换器拉起新版本。
    pub fn startup_reconcile(
        data_dir: &Path,
        current_version: &str,
        current_exe: &Path,
    ) -> PendingUpdate {
        let _ = cleanup_stale_stages(&std::env::temp_dir());
        cleanup_previous_binaries(data_dir, std::slice::from_ref(&current_exe.to_path_buf()));
        reconcile_pending_update(data_dir, current_version, |manifest_path, manifest| {
            let mut updated = manifest.clone();
            ensure_gui_relaunch_args(manifest_path, &mut updated)?;
            // 若上次异常退出后仍有本地服务进程在后台驻留，装弹前先停止并等待端口与 PID 退出
            if let Some(runtime_dir) = data_dir.parent().map(|p| p.join("run")) {
                drain_local_daemon_blocking(&runtime_dir, Some(current_exe), DEFAULT_STOP_TIMEOUT);
            }
            let armed = arm_replacer(data_dir, manifest_path, current_exe, true)?;
            // 启动对账返回 Armed 后主进程立刻退出，交由操作系统进程终止时释放管道唤醒替换器
            armed.keep_until_exit();
            Ok(())
        })
    }

    /// 带本地 6 小时 Fresh TTL + `ETag` 缓存的检查更新（`force = true` 用于用户手动点击「检查更新」）。
    pub async fn check_cached(&mut self, force: bool) -> &UpdateState {
        let Ok(Some((client, config, cache_path))) = self.begin_background_check() else {
            return &self.state;
        };
        let res = check_latest_cached(&client, &config, &cache_path, force).await;
        self.apply_check_result(res)
    }

    /// 手动或自动检查更新（防重入：处于 `Checking`/`Downloading`/`Ready` 时直接返回当前状态）。
    pub async fn check(&mut self) -> &UpdateState {
        let Ok(Some((client, config, _))) = self.begin_background_check() else {
            return &self.state;
        };
        let res = check_latest(&client, &config).await;
        self.apply_check_result(res)
    }

    /// 下载、四重校验、持久化暂存至 `<data-dir>/update/`，并立即以 `relaunch = false` 装弹替换器。
    pub async fn download_and_arm(
        &mut self,
        offer: ReleaseOffer,
    ) -> Result<&PreparedUpdate, OtaError> {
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

    /// 点击「立即重启更新」：先经 `daemonctl` 停止本地服务进程并等待端口与 PID 退出，
    /// 写入 `relaunch_args = ["--gui"]`，取消冗余后台替换器，再以 `relaunch = true` 装弹替换器。
    ///
    /// 即使调用方传入 `daemon = None`（例如此前经托盘重启或停止过本地服务），仍会经 `self.dirs.runtime`
    /// 探测并停止任何运行中的本地服务；若本地服务已处于停止状态则静默放行，不阻断更新。
    ///
    /// 调用方在返回 `Ok` 后应调用 [`ArmedReplacer::keep_until_exit`] 并立即优雅退出进程。
    pub async fn restart_to_apply(
        &mut self,
        daemon: Option<DaemonCtl>,
    ) -> Result<ArmedReplacer, OtaError> {
        let manifest_path = match &mut self.state {
            UpdateState::Ready(p) => {
                ensure_gui_relaunch_args(&p.manifest_path, &mut p.manifest)?;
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
        // 先终止并清理此前的 relaunch=false 后台 helper，避免 Windows 上双 helper 竞态
        // 且避免后续 session 线程退出 Drop `DesktopUpdater` 时提前唤醒旧 helper
        if let Some(old) = self.armed_background.take() {
            old.cancel();
        }
        arm_replacer(&self.dirs.data, &manifest_path, &self.current_exe, true)
    }

    /// 当前运行是否处于自动豁免环境（开发调试构建或 `ZENPIE_NO_UPDATE=1`）。
    pub fn auto_disabled() -> bool {
        is_update_disabled()
    }
}

/// 统一单二进制 `zenpie` 默认以命令行模式启动，因此桌面端 OTA 装弹前必须把 `relaunch_args`
/// 显式写为 `["--gui"]` 并原子回写 `manifest.json`，确保更新完成后自动重新打开桌面界面。
fn ensure_gui_relaunch_args(
    manifest_path: &Path,
    manifest: &mut zenpie_x::ota::PendingManifest,
) -> Result<(), OtaError> {
    let want = vec![crate::win_install::GUI_ARG.to_string()];
    if manifest.relaunch_args == want {
        return Ok(());
    }
    manifest.relaunch_args = want;
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|e| OtaError::InvalidManifest(format!("序列化更新清单失败：{e}")))?;
    zenpie_x::atomic_write(manifest_path, &bytes)
        .map_err(|e| OtaError::Io(format!("写回 manifest.json 重启参数失败：{e}")))
}

/// Return `true` if `<data_dir>/update/manifest.json` holds a valid staged OTA update strictly
/// newer than `current_version` (meaning an armed replacer will swap binaries upon exit).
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

/// Best-effort synchronous stop of the local `zenpie serve` instance (waiting for IPC, TCP ports,
/// and Windows executable image release) before exiting into an OTA binary replacement.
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

/// Derive the instance `<root>/run` directory and target `zenpie` binary path from
/// `<root>/data/update/manifest.json` for `--zenpie-apply-update` defense-in-depth stopping.
pub fn manifest_daemon_drain_targets(manifest_path: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let update_dir = manifest_path.parent()?;
    let data_dir = update_dir.parent()?;
    let root_dir = data_dir.parent()?;
    let runtime_dir = root_dir.join("run");
    let bin_name = format!("zenpie{}", std::env::consts::EXE_SUFFIX);
    let bin_target = std::fs::read(manifest_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<zenpie_x::ota::PendingManifest>(&raw).ok())
        .and_then(|m| {
            m.entries
                .into_iter()
                .find(|e| e.name == bin_name)
                .map(|e| e.target_path)
        });
    Some((runtime_dir, bin_target))
}

/// Best-effort stop of any lingering local `zenpie serve` right before `--zenpie-apply-update`
/// swaps binaries and relaunches the new desktop binary.
pub fn drain_daemon_for_manifest(manifest_path: &Path) {
    if let Some((runtime_dir, daemon_target)) = manifest_daemon_drain_targets(manifest_path) {
        drain_local_daemon_blocking(&runtime_dir, daemon_target.as_deref(), DEFAULT_STOP_TIMEOUT);
    }
}
