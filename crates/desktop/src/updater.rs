//! 桌面端双进程 OTA 控制器（04-cicd-ota.md §5.1–§5.6）。
//!
//! 纯 Rust、无 GUI 依赖：管理偏好设置、状态机防重入、下载暂存与后台装弹（`relaunch = false`），
//! 以及点击「立即重启更新」时的 `daemonctl` 优雅排空 + 双二进制替换装弹（`relaunch = true`）。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::{ArmedReplacer, arm_replacer, ensure_target_writable};
use zenpie_x::ota::{
    AssetFamily, HttpClient, OtaConfig, OtaError, PendingUpdate, PreparedUpdate, ReleaseOffer,
    UpdateState, check_latest, check_latest_cached, cleanup_previous_binaries,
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
    checked_at: u64,
    state: SharedOtaState,
}

static SHARED_OTA_CHECK: OnceLock<Mutex<Option<SharedOtaEntry>>> = OnceLock::new();

fn shared_ota_slot() -> &'static Mutex<Option<SharedOtaEntry>> {
    SHARED_OTA_CHECK.get_or_init(|| Mutex::new(None))
}

fn record_shared_ota(api_base: &str, current_version: &str, state: SharedOtaState) {
    let mut guard = shared_ota_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *guard = Some(SharedOtaEntry {
        api_base: api_base.to_string(),
        current_version: current_version.to_string(),
        checked_at: zenpie_x::now_unix_secs(),
        state,
    });
}

fn read_shared_ota(api_base: &str, current_version: &str) -> Option<SharedOtaState> {
    let guard = shared_ota_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let entry = guard.as_ref()?;
    if entry.api_base != api_base || entry.current_version != current_version {
        return None;
    }
    match &entry.state {
        SharedOtaState::Available(offer) => {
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
    /// 自动更新未锁定且无权限扩张的安全插件补丁（默认关闭；遵循 ADR-0013，高风险权限变更与 rust-dylib 升格绝不自动应用）。
    #[serde(default)]
    pub auto_update_plugins: bool,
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
        }
    }
}

impl UpdatePreferences {
    /// 从 `<dir>/update-prefs.json` 读取（损坏时备份 `.corrupt.<ts>` 并回退默认值）。
    pub fn load(dir: &Path) -> Self {
        let (prefs, _) = zenpie_x::load_json_or_quarantine::<Self>(&dir.join(PREFS_FILE));
        prefs
    }

    /// 优先从 `<config>/update-prefs.json` 读取，兼容旧 `<data>/update-prefs.json`。
    pub fn load_from_dirs(dirs: &Dirs) -> Self {
        let primary = dirs.update_prefs_path();
        if primary.is_file() {
            let (prefs, _) = zenpie_x::load_json_or_quarantine::<Self>(&primary);
            prefs
        } else {
            Self::load(&dirs.data)
        }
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
        config: OtaConfig,
        dirs: Dirs,
        current_exe: PathBuf,
    ) -> Result<Self, OtaError> {
        let prefs = UpdatePreferences::load_from_dirs(&dirs);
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
        })
    }

    /// 官方默认配置。
    pub fn for_current_process(data_dir: PathBuf) -> Result<Self, OtaError> {
        let exe = std::env::current_exe().map_err(|e| OtaError::Io(e.to_string()))?;
        Self::new(
            OtaConfig::official(AssetFamily::Desktop, env!("CARGO_PKG_VERSION")),
            data_dir,
            exe,
        )
    }

    /// 官方默认配置（完整 `Dirs`）。
    pub fn for_current_process_dirs(dirs: Dirs) -> Result<Self, OtaError> {
        let exe = std::env::current_exe().map_err(|e| OtaError::Io(e.to_string()))?;
        Self::new_with_dirs(
            OtaConfig::official(AssetFamily::Desktop, env!("CARGO_PKG_VERSION")),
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
                record_shared_ota(
                    &self.config.api_base,
                    &self.config.current_version,
                    SharedOtaState::Available(offer.clone()),
                );
                self.state = UpdateState::Available(offer);
            }
            Ok(None) => {
                record_shared_ota(
                    &self.config.api_base,
                    &self.config.current_version,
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
        record_shared_ota(
            &self.config.api_base,
            &self.config.current_version,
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
        match read_shared_ota(&self.config.api_base, &self.config.current_version) {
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
        prefs.save(&self.dirs.config)?;
        self.prefs = prefs;
        Ok(())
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
            UpdateState::Available(offer) => Some(format!("更新可用 v{}", offer.version)),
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
        let daemon_bin = companion_daemon_path(current_exe);
        let mut targets = vec![current_exe.to_path_buf()];
        if let Some(bin) = &daemon_bin {
            targets.push(bin.clone());
        }
        cleanup_previous_binaries(data_dir, &targets);
        reconcile_pending_update(data_dir, current_version, |manifest_path, _| {
            // 若上次异常退出后仍有本机 zenpied 在后台驻留，装弹前先彻底排空并等待端口与 Windows 映像锁释放
            if let Some(runtime_dir) = data_dir.parent().map(|p| p.join("run")) {
                drain_local_daemon_blocking(
                    &runtime_dir,
                    daemon_bin.as_deref(),
                    DEFAULT_STOP_TIMEOUT,
                );
            }
            let armed = arm_replacer(data_dir, manifest_path, current_exe, true)?;
            // 启动对账返回 Armed 后宿主立刻退出，交由操作系统进程终止时释放管道唤醒替换器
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

    /// 点击「立即重启更新」：先经 `daemonctl` 排空停止本机 `zenpied` 并等待端口与映像锁释放，
    /// 取消冗余后台替换器，再以 `relaunch = true` 装弹替换器。
    ///
    /// 即使调用方传入 `daemon = None`（例如此前经托盘重启或停止过网关），仍会经 `self.dirs.runtime`
    /// 探测并排空任何运行中的本机 `zenpied`；若网关已处于停止状态则静默放行，不阻断更新。
    ///
    /// 调用方在返回 `Ok` 后应调用 [`ArmedReplacer::keep_until_exit`] 并立即优雅退出进程。
    pub async fn restart_to_apply(
        &mut self,
        daemon: Option<DaemonCtl>,
    ) -> Result<ArmedReplacer, OtaError> {
        let manifest_path = match &self.state {
            UpdateState::Ready(p) => p.manifest_path.clone(),
            _ => {
                return Err(OtaError::InvalidManifest(
                    "尚未下载就绪，无法重启更新".into(),
                ));
            }
        };
        let daemon_bin = companion_daemon_path(&self.current_exe);
        if let Some(ctl) = daemon {
            ctl.stop_for_update()
                .await
                .map_err(|e| OtaError::Replace(format!("排空本机 zenpied 失败：{e}")))?;
        } else {
            stop_running_daemon(
                &self.dirs.runtime,
                daemon_bin.as_deref(),
                DEFAULT_STOP_TIMEOUT,
            )
            .await
            .map_err(|e| OtaError::Replace(format!("排空本机 zenpied 失败：{e}")))?;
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

fn companion_daemon_path(desktop_exe: &Path) -> Option<PathBuf> {
    desktop_exe
        .parent()
        .map(|p| p.join(format!("zenpied{}", std::env::consts::EXE_SUFFIX)))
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

/// Best-effort synchronous drain of the local `zenpied` daemon (waiting for IPC, TCP ports, and
/// Windows executable image release) before exiting into an OTA binary replacement.
pub fn drain_local_daemon_blocking(
    runtime_dir: &Path,
    daemon_bin: Option<&Path>,
    deadline: Duration,
) {
    if let Err(err) = stop_local_daemon_blocking(runtime_dir, daemon_bin, deadline) {
        tracing::warn!(
            runtime = %runtime_dir.display(),
            "best-effort local zenpied drain did not complete cleanly before OTA swap: {err}"
        );
    }
}

/// Derive the instance `<root>/run` directory and companion `zenpied` target binary from
/// `<root>/data/update/manifest.json` for `--zenpie-apply-update` defense-in-depth draining.
pub fn manifest_daemon_drain_targets(manifest_path: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let update_dir = manifest_path.parent()?;
    let data_dir = update_dir.parent()?;
    let root_dir = data_dir.parent()?;
    let runtime_dir = root_dir.join("run");
    let daemon_name = format!("zenpied{}", std::env::consts::EXE_SUFFIX);
    let daemon_target = std::fs::read(manifest_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<zenpie_x::ota::PendingManifest>(&raw).ok())
        .and_then(|m| {
            m.entries
                .into_iter()
                .find(|e| e.name == daemon_name)
                .map(|e| e.target_path)
        });
    Some((runtime_dir, daemon_target))
}

/// Best-effort drain of any lingering local `zenpied` right before `--zenpie-apply-update` swaps
/// binaries and relaunches the new desktop binary.
pub fn drain_daemon_for_manifest(manifest_path: &Path) {
    if let Some((runtime_dir, daemon_target)) = manifest_daemon_drain_targets(manifest_path) {
        drain_local_daemon_blocking(&runtime_dir, daemon_target.as_deref(), DEFAULT_STOP_TIMEOUT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_offer() -> ReleaseOffer {
        ReleaseOffer {
            version: "99.0.0".into(),
            tag: "v99.0.0".into(),
            asset_name: "zenpie-desktop-v99.0.0-x86_64-pc-windows-msvc.zip".into(),
            download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v99.0.0/zenpie-desktop-v99.0.0-x86_64-pc-windows-msvc.zip".into(),
            checksum_url: "https://github.com/ZenAppDev/zenpie/releases/download/v99.0.0/zenpie-desktop-v99.0.0-x86_64-pc-windows-msvc.zip.sha256".into(),
            notes_url: None,
            is_zip: true,
        }
    }

    #[test]
    fn apply_check_result_updates_authoritative_state_without_clobbering_ready() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("bin/zenpie-desktop.exe");
        let mut updater = DesktopUpdater::new(
            OtaConfig::official(AssetFamily::Desktop, "0.1.0"),
            dir.path().join("data"),
            exe,
        )
        .expect("updater");
        assert!(!updater.is_ready());

        updater.apply_check_result(Ok(Some(sample_offer())));
        assert!(matches!(updater.state(), UpdateState::Available(_)));
        assert_eq!(updater.topbar_hint().as_deref(), Some("更新可用 v99.0.0"));

        updater.apply_check_result(Ok(None));
        assert_eq!(updater.state(), &UpdateState::UpToDate);

        updater.apply_check_result(Err(OtaError::Http("timeout".into())));
        assert!(matches!(updater.state(), UpdateState::Failed(_)));
    }

    #[test]
    fn begin_download_fails_fast_when_target_dir_missing_and_recovers_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_exe = dir.path().join("nonexistent-dir/zenpie-desktop.exe");
        let mut updater = DesktopUpdater::new(
            OtaConfig::official(AssetFamily::Desktop, "0.1.0"),
            dir.path().join("data"),
            missing_exe,
        )
        .expect("updater");

        let err = updater
            .begin_background_download("99.0.0".into())
            .expect_err("must fail on non-writable/missing target dir");
        assert!(matches!(err, OtaError::TargetNotWritable(_)));
        assert!(
            matches!(updater.state(), UpdateState::Failed(_)),
            "失败后不能停留在 Downloading 阻塞后续重试"
        );
        assert!(!updater.state().is_busy_or_ready());
    }

    #[test]
    fn begin_background_check_refreshes_network_config_and_guards_reentrancy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        std::fs::create_dir_all(&dirs.config).expect("mkdir config");
        let exe = dir.path().join("bin/zenpie-desktop.exe");
        let mut updater = DesktopUpdater::new_with_dirs(
            OtaConfig::official(AssetFamily::Desktop, "0.4.0"),
            dirs.clone(),
            exe,
        )
        .expect("updater");

        // 新写入的自定义代理配置无需重启即可生效
        zenpie_x::proxy::save_network_config(
            &dirs,
            &NetworkConfig {
                mode: zenpie_x::proxy::ProxyMode::Custom,
                http_proxy: None,
                https_proxy: Some("http://127.0.0.1:7897".into()),
                all_proxy: None,
                no_proxy: zenpie_x::proxy::DEFAULT_NO_PROXY.into(),
            },
        )
        .expect("save network.toml");

        let started = updater
            .begin_background_check()
            .expect("begin check with valid custom proxy");
        assert!(started.is_some());
        assert_eq!(updater.state(), &UpdateState::Checking);

        // Checking 期间防重入
        let duplicate = updater
            .begin_background_check()
            .expect("re-entrant check returns None");
        assert!(duplicate.is_none());

        // 结束后动态损坏 network.toml，再次检查必须立刻读取到最新文件并转入 Failed
        updater.apply_check_result(Ok(None));
        assert_eq!(updater.state(), &UpdateState::UpToDate);
        std::fs::write(dirs.network_config_path(), "mode = [invalid toml")
            .expect("write corrupt network.toml");

        let err = updater
            .begin_background_check()
            .expect_err("corrupt network.toml must be observed on refresh");
        assert!(matches!(err, OtaError::Http(_)));
        assert!(matches!(updater.state(), UpdateState::Failed(_)));
    }

    #[test]
    fn has_pending_update_and_manifest_drain_targets_validate_staged_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        dirs.ensure().expect("ensure dirs");
        let update_dir = dirs.data.join("update");
        std::fs::create_dir_all(&update_dir).expect("mkdir update");
        let manifest_path = update_dir.join("manifest.json");

        assert!(!has_pending_update(&dirs.data, "0.4.3"));

        let daemon_name = format!("zenpied{}", std::env::consts::EXE_SUFFIX);
        let desktop_name = format!("zenpie-desktop{}", std::env::consts::EXE_SUFFIX);
        let bin_dir = dir.path().join("bin");
        let daemon_target = bin_dir.join(&daemon_name);
        let desktop_target = bin_dir.join(&desktop_name);

        let write_manifest = |version: &str, entries: Vec<zenpie_x::ota::PendingBinary>| {
            let manifest = zenpie_x::ota::PendingManifest {
                version: version.into(),
                family: AssetFamily::Desktop,
                entries,
                relaunch_target: Some(desktop_target.clone()),
                relaunch_args: Vec::new(),
            };
            std::fs::write(
                &manifest_path,
                serde_json::to_vec(&manifest).expect("serialize manifest"),
            )
            .expect("write manifest");
        };

        let sample_entries = vec![
            zenpie_x::ota::PendingBinary {
                name: desktop_name,
                pending_file: "zenpie-desktop.pending".into(),
                target_path: desktop_target.clone(),
                sha256: "a".repeat(64),
            },
            zenpie_x::ota::PendingBinary {
                name: daemon_name,
                pending_file: "zenpied.pending".into(),
                target_path: daemon_target.clone(),
                sha256: "b".repeat(64),
            },
        ];

        // Same version or empty entries -> not pending.
        write_manifest("0.4.3", sample_entries.clone());
        assert!(!has_pending_update(&dirs.data, "0.4.3"));
        write_manifest("0.4.4", Vec::new());
        assert!(!has_pending_update(&dirs.data, "0.4.3"));

        // Strictly newer version with valid entries -> pending + resolves runtime & daemon path.
        write_manifest("0.4.4", sample_entries);
        assert!(has_pending_update(&dirs.data, "0.4.3"));
        let (runtime, target) =
            manifest_daemon_drain_targets(&manifest_path).expect("drain targets");
        assert_eq!(runtime, dirs.runtime);
        assert_eq!(target, Some(daemon_target));
    }

    #[tokio::test]
    async fn restart_to_apply_drains_running_local_daemon_even_when_ctl_is_none() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use zenpie_x::ipc::{Endpoint, IpcServer};

        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        dirs.ensure().expect("ensure dirs");
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let current_exe = bin_dir.join(format!("zenpie-desktop{}", std::env::consts::EXE_SUFFIX));
        let daemon_exe = bin_dir.join(format!("zenpied{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&current_exe, b"desktop-v1").expect("write desktop");
        std::fs::write(&daemon_exe, b"daemon-v1").expect("write daemon");

        // Stage a valid manifest and put updater in Ready state without leaving helper running.
        let update_dir = dirs.data.join("update");
        std::fs::create_dir_all(&update_dir).expect("mkdir update");
        let manifest_path = update_dir.join("manifest.json");
        let manifest = zenpie_x::ota::PendingManifest {
            version: "0.4.4".into(),
            family: AssetFamily::Desktop,
            entries: vec![
                zenpie_x::ota::PendingBinary {
                    name: format!("zenpie-desktop{}", std::env::consts::EXE_SUFFIX),
                    pending_file: "zenpie-desktop.pending".into(),
                    target_path: current_exe.clone(),
                    sha256: "a".repeat(64),
                },
                zenpie_x::ota::PendingBinary {
                    name: format!("zenpied{}", std::env::consts::EXE_SUFFIX),
                    pending_file: "zenpied.pending".into(),
                    target_path: daemon_exe.clone(),
                    sha256: "b".repeat(64),
                },
            ],
            relaunch_target: Some(current_exe.clone()),
            relaunch_args: Vec::new(),
        };
        std::fs::write(
            &manifest_path,
            serde_json::to_vec(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let mut updater = DesktopUpdater::new_with_dirs(
            OtaConfig::official(AssetFamily::Desktop, "0.4.3"),
            dirs.clone(),
            // Use the real current test binary on Windows so `arm_windows_helper` can copy a valid
            // executable, while manifest targets live inside temp `bin_dir`.
            if cfg!(windows) {
                std::env::current_exe().expect("current_exe")
            } else {
                current_exe.clone()
            },
        )
        .expect("updater");
        updater.state = UpdateState::Ready(PreparedUpdate {
            version: "0.4.4".into(),
            manifest_path: manifest_path.clone(),
            manifest,
        });

        // Start a mock local zenpied IPC + TCP listener at `dirs.runtime`.
        let ep = Endpoint::for_runtime(&dirs.runtime);
        let ipc_server = IpcServer::bind(&ep).await.expect("bind ipc");
        let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind tcp");
        let tcp_addr = tcp_listener.local_addr().expect("local addr");
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_c = Arc::clone(&stopped);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let stop_tx = Arc::new(std::sync::Mutex::new(Some(stop_tx)));
        let addr_str = tcp_addr.to_string();
        let server_task = tokio::spawn(async move {
            let _ = ipc_server
                .serve(
                    move |req| {
                        let addr_str = addr_str.clone();
                        let stop_tx = Arc::clone(&stop_tx);
                        let stopped_c = Arc::clone(&stopped_c);
                        async move {
                            let v: serde_json::Value =
                                serde_json::from_slice(&req).unwrap_or_default();
                            match v.get("cmd").and_then(serde_json::Value::as_str) {
                                Some("status") => serde_json::to_vec(&serde_json::json!({
                                    "ok": {
                                        "version": "0.4.3",
                                        "inference_addr": addr_str,
                                        "admin_addr": addr_str,
                                    }
                                }))
                                .unwrap_or_default(),
                                Some("stop") => {
                                    stopped_c.store(true, Ordering::SeqCst);
                                    if let Some(tx) = stop_tx
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .take()
                                    {
                                        let _ = tx.send(());
                                    }
                                    br#"{"ok":"stopping"}"#.to_vec()
                                }
                                _ => br#"{"err":"unknown"}"#.to_vec(),
                            }
                        }
                    },
                    async {
                        let _ = stop_rx.await;
                    },
                )
                .await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            drop(tcp_listener);
        });

        let armed = updater
            .restart_to_apply(None)
            .await
            .expect("restart_to_apply must drain running daemon even with ctl=None");
        // Immediately cancel the test helper so it never mutates files after test exit.
        armed.cancel();

        assert!(
            stopped.load(Ordering::SeqCst),
            "restart_to_apply(None) must still stop the running local zenpied via runtime IPC"
        );
        let rebound = tokio::net::TcpListener::bind(tcp_addr)
            .await
            .expect("TCP port must already be released when restart_to_apply returns");
        drop(rebound);
        let _ = server_task.await;
    }

    #[test]
    fn update_preferences_serde_roundtrip_and_legacy_defaults() {
        // Legacy update-prefs.json without `auto_update_plugins` must default to false.
        let legacy_json = r#"{ "auto_check": true, "auto_download": true }"#;
        let parsed: UpdatePreferences =
            serde_json::from_str(legacy_json).expect("deserialize legacy prefs");
        assert!(parsed.auto_check);
        assert!(parsed.auto_download);
        assert!(!parsed.auto_update_plugins);

        // Full roundtrip preserves all three fields on disk.
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        dirs.ensure().expect("ensure dirs");
        let custom = UpdatePreferences {
            auto_check: false,
            auto_download: true,
            auto_update_plugins: true,
        };
        custom.save(&dirs.config).expect("save prefs");
        let reloaded = UpdatePreferences::load_from_dirs(&dirs);
        assert_eq!(reloaded, custom);
    }

    #[test]
    fn shared_offer_hydrates_new_updater_without_redundant_check() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        dirs.ensure().expect("dirs");
        let exe = dir.path().join("bin/zenpie-desktop.exe");

        let mut cfg = OtaConfig::official(AssetFamily::Desktop, "0.4.5");
        cfg.api_base = "https://shared-hydration-test.invalid/repos/zenpie".into();

        // Simulate tray updater discovering an update and then being dropped
        let mut tray_updater =
            DesktopUpdater::new_with_dirs(cfg.clone(), dirs.clone(), exe.clone())
                .expect("tray updater");
        tray_updater.apply_check_result(Ok(Some(sample_offer())));
        drop(tray_updater);

        // New main-window updater hydrates immediately from shared state
        let mut main_updater = DesktopUpdater::new_with_dirs(cfg, dirs, exe).expect("main updater");
        assert!(
            main_updater.hydrate_from_shared_or_staged(),
            "main window updater must hydrate previously discovered tray offer"
        );
        assert!(matches!(
            main_updater.state(),
            UpdateState::Available(o) if o.version == "99.0.0"
        ));
        assert_eq!(
            main_updater.topbar_hint().as_deref(),
            Some("更新可用 v99.0.0")
        );
    }

    #[test]
    fn staged_manifest_on_disk_hydrates_ready_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        dirs.ensure().expect("dirs");
        let exe = dir.path().join("bin/zenpie-desktop.exe");
        let update_dir = dirs.data.join("update");
        std::fs::create_dir_all(&update_dir).expect("mkdir update");
        let pending_file = "zenpie-desktop.exe.pending";
        std::fs::write(update_dir.join(pending_file), b"MZfake").expect("write pending");
        let manifest = zenpie_x::ota::PendingManifest {
            version: "0.4.9".into(),
            family: AssetFamily::Desktop,
            entries: vec![zenpie_x::ota::PendingBinary {
                name: "zenpie-desktop.exe".into(),
                pending_file: pending_file.into(),
                target_path: exe.clone(),
                sha256: "0".repeat(64),
            }],
            relaunch_target: Some(exe.clone()),
            relaunch_args: Vec::new(),
        };
        std::fs::write(
            update_dir.join("manifest.json"),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )
        .expect("write manifest");

        let mut cfg = OtaConfig::official(AssetFamily::Desktop, "0.4.6");
        cfg.api_base = "https://staged-hydration-test.invalid/repos/zenpie".into();
        let mut updater = DesktopUpdater::new_with_dirs(cfg, dirs, exe).expect("updater");
        assert!(updater.hydrate_from_shared_or_staged());
        assert!(updater.is_ready());
        assert_eq!(updater.topbar_hint().as_deref(), Some("重启以更新"));
    }
}
