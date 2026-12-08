//! 桌面端双进程 OTA 控制器（04-cicd-ota.md §5.1–§5.6）。
//!
//! 纯 Rust、无 GUI 依赖：管理偏好设置、状态机防重入、下载暂存与后台装弹（`relaunch = false`），
//! 以及点击「立即重启更新」时的 `daemonctl` 优雅排空 + 双二进制替换装弹（`relaunch = true`）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::{ArmedReplacer, arm_replacer};
use zenpie_x::ota::{
    AssetFamily, HttpClient, OtaConfig, OtaError, PendingUpdate, PreparedUpdate, ReleaseOffer,
    UpdateState, check_latest, check_latest_cached, cleanup_previous_binaries,
    cleanup_stale_stages, download_and_stage, http_client, is_update_disabled,
    reconcile_pending_update,
};

use crate::daemonctl::DaemonCtl;

const PREFS_FILE: &str = "update-prefs.json";

/// 设置页可控的更新偏好（04-cicd-ota.md §5.6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreferences {
    /// 启动与每日检查更新（仅只读 HTTPS，零遥测）。
    #[serde(default = "yes")]
    pub auto_check: bool,
    /// 自动后台下载已校验更新包（默认关闭，遵循「默认不越界」）。
    #[serde(default)]
    pub auto_download: bool,
}

fn yes() -> bool {
    true
}

impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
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
    config_dir: PathBuf,
    data_dir: PathBuf,
    cache_dir: PathBuf,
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

    /// 使用完整 `~/.zenpie/` 目录布局构建控制器（偏好写 `config/`，缓存写 `cache/`，暂存写 `data/update/`）。
    pub fn new_with_dirs(
        config: OtaConfig,
        dirs: Dirs,
        current_exe: PathBuf,
    ) -> Result<Self, OtaError> {
        let prefs = UpdatePreferences::load_from_dirs(&dirs);
        let client = http_client()?;
        Ok(Self {
            config,
            config_dir: dirs.config,
            data_dir: dirs.data,
            cache_dir: dirs.cache,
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

    /// 当前偏好设置。
    pub fn prefs(&self) -> &UpdatePreferences {
        &self.prefs
    }

    /// 修改并持久化偏好设置至 `<config>/update-prefs.json`。
    pub fn set_prefs(&mut self, prefs: UpdatePreferences) -> Result<(), OtaError> {
        prefs.save(&self.config_dir)?;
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
        let mut targets = vec![current_exe.to_path_buf()];
        if let Some(parent) = current_exe.parent() {
            targets.push(parent.join(format!("zenpied{}", std::env::consts::EXE_SUFFIX)));
        }
        cleanup_previous_binaries(data_dir, &targets);
        reconcile_pending_update(data_dir, current_version, |manifest_path, _| {
            let armed = arm_replacer(data_dir, manifest_path, current_exe, true)?;
            // 启动对账返回 Armed 后宿主立刻退出，不让 Drop 关闭任何句柄外，进程退出本身即释放。
            std::mem::forget(armed);
            Ok(())
        })
    }

    /// 带本地 6 小时 Fresh TTL + `ETag` 缓存的检查更新（`force = true` 用于用户手动点击「检查更新」）。
    pub async fn check_cached(&mut self, force: bool) -> &UpdateState {
        if self.state.is_busy_or_ready() {
            return &self.state;
        }
        self.state = UpdateState::Checking;
        let cache_path = self.cache_dir.join("ota-latest.json");
        match check_latest_cached(&self.client, &self.config, &cache_path, force).await {
            Ok(Some(offer)) => {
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

    /// 手动或自动检查更新（防重入：处于 `Checking`/`Downloading`/`Ready` 时直接返回当前状态）。
    pub async fn check(&mut self) -> &UpdateState {
        if self.state.is_busy_or_ready() {
            return &self.state;
        }
        self.state = UpdateState::Checking;
        match check_latest(&self.client, &self.config).await {
            Ok(Some(offer)) => {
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

    /// 下载、四重校验、持久化暂存至 `<data-dir>/update/`，并立即以 `relaunch = false` 装弹替换器。
    pub async fn download_and_arm(
        &mut self,
        offer: ReleaseOffer,
    ) -> Result<&PreparedUpdate, OtaError> {
        let target_dir = self
            .current_exe
            .parent()
            .ok_or_else(|| OtaError::Io("无法确定当前安装目录".into()))?
            .to_path_buf();
        self.state = UpdateState::Downloading {
            version: offer.version.clone(),
        };
        let prepared = match download_and_stage(
            &self.client,
            &self.config,
            &offer,
            &self.data_dir,
            &target_dir,
        )
        .await
        {
            Ok(p) => p,
            Err(e) => {
                self.state = UpdateState::Failed(e.to_string());
                return Err(e);
            }
        };
        let armed = arm_replacer(
            &self.data_dir,
            &prepared.manifest_path,
            &self.current_exe,
            false,
        )?;
        self.armed_background = Some(armed);
        self.state = UpdateState::Ready(prepared);
        match &self.state {
            UpdateState::Ready(p) => Ok(p),
            _ => unreachable!(),
        }
    }

    /// 点击「立即重启更新」：先经 `daemonctl` 排空停止本机 `zenpied`，再以 `relaunch = true` 装弹替换器。
    ///
    /// 调用方在返回 `Ok` 后应立即优雅退出进程。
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
        if let Some(ctl) = daemon {
            ctl.stop()
                .await
                .map_err(|e| OtaError::Replace(format!("排空本机 zenpied 失败：{e}")))?;
        }
        arm_replacer(&self.data_dir, &manifest_path, &self.current_exe, true)
    }

    /// 当前运行是否处于自动豁免环境（开发调试构建或 `ZENPIE_NO_UPDATE=1`）。
    pub fn auto_disabled() -> bool {
        is_update_disabled()
    }
}
