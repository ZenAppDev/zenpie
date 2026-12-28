use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use tokio::sync::watch;
use zenpie_api::{
    OtaApplyRequest, OtaChannelDto, OtaCheckResponse, OtaDownloadRequest, OtaPreferencesDto,
    OtaSnapshotDto, paths,
};
use zenpie_x::dirs::Dirs;
use zenpie_x::json::json;
use zenpie_x::ota::{
    AssetFamily, DEFAULT_IDLE_AUTO_UPDATE_SECS, DownloadPrep, HttpClient, IdleAutoUpdateCheck,
    OtaConfig, OtaDriver, OtaError, OtaLock, OtaPhase, OtaStatus, ReleaseOffer, UpdateChannel,
    UpdatePreferences, check_latest_cached, download_and_stage_with_progress,
    http_client_with_network_config, is_update_disabled, should_auto_apply_when_idle,
};
use zenpie_x::proxy::{NetworkConfig, load_network_config};

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(15);
const PERIODIC_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(5);

pub(crate) struct GatewayOtaManager {
    inner: Mutex<OtaInner>,
    op_lock: tokio::sync::Mutex<()>,
    relaunch_args: Mutex<Vec<String>>,
    wake: Arc<tokio::sync::Notify>,
    dirs: Dirs,
    current_exe: Option<PathBuf>,
    auto_disabled: bool,
}

struct OtaInner {
    driver: Option<OtaDriver>,
    client: Option<HttpClient>,
}

impl GatewayOtaManager {
    pub(crate) fn new(dirs: Dirs, relaunch_args: Vec<String>) -> Self {
        let current_exe = std::env::current_exe().ok();
        let auto_disabled = cfg!(debug_assertions) || is_update_disabled();
        let driver = current_exe.as_ref().map(|exe| {
            let mut driver = OtaDriver::new(
                OtaConfig::official(AssetFamily::Zenpie, env!("CARGO_PKG_VERSION")),
                dirs.clone(),
                exe.clone(),
            );
            driver.reload_from_disk();
            driver
        });
        let client = build_http_client(&dirs).ok();
        Self {
            inner: Mutex::new(OtaInner { driver, client }),
            op_lock: tokio::sync::Mutex::new(()),
            relaunch_args: Mutex::new(relaunch_args),
            wake: Arc::new(tokio::sync::Notify::new()),
            dirs,
            current_exe,
            auto_disabled,
        }
    }

    pub(crate) fn notify_wake(&self) {
        self.wake.notify_one();
    }

    pub(crate) fn sync_prefs_from_disk(&self) -> UpdatePreferences {
        let disk = UpdatePreferences::load_from_dirs(&self.dirs);
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(driver) = guard.driver.as_mut()
            && *driver.prefs() != disk
        {
            driver.adopt_prefs(disk.clone());
        }
        disk
    }

    pub(crate) fn refresh_http_client(&self) {
        if let Ok(c) = build_http_client(&self.dirs) {
            self.inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .client = Some(c);
        }
    }

    fn snapshot_locked(
        &self,
        guard: &OtaInner,
        fallback_prefs: Option<UpdatePreferences>,
    ) -> OtaSnapshotDto {
        let prefs = guard
            .driver
            .as_ref()
            .map(|d| d.prefs().clone())
            .or(fallback_prefs)
            .unwrap_or_else(|| UpdatePreferences::load_from_dirs(&self.dirs));
        let status = guard
            .driver
            .as_ref()
            .map_or_else(|| OtaStatus::load(&self.dirs.data), |d| d.status().clone());
        let external_manager = guard
            .driver
            .as_ref()
            .and_then(|d| d.external_manager().map(|m| m.display_name().to_string()));
        snapshot_from_parts(prefs, status, self.auto_disabled, external_manager)
    }

    pub(crate) fn snapshot(&self) -> OtaSnapshotDto {
        let disk_prefs = self.sync_prefs_from_disk();
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        self.snapshot_locked(&guard, Some(disk_prefs))
    }

    pub(crate) fn reload_prefs_and_emit(&self, shared: &Shared) -> OtaSnapshotDto {
        let snap = self.snapshot();
        shared.emit(
            "ota.updated",
            zenpie_x::json::to_value(&snap).unwrap_or_default(),
        );
        if snap.prefs.auto_check || snap.prefs.auto_download || snap.prefs.auto_apply {
            self.notify_wake();
        }
        if snap.prefs.auto_update_plugins {
            shared.plugin_sync_wake.notify_one();
        }
        if snap.prefs.auto_update_skills {
            shared.skills_sync_wake.notify_one();
        }
        snap
    }

    pub(crate) fn set_prefs(&self, prefs: OtaPreferencesDto) -> Result<OtaSnapshotDto, AdminError> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut existing = guard.driver.as_ref().map_or_else(
            || UpdatePreferences::load_from_dirs(&self.dirs),
            |d| d.prefs().clone(),
        );
        existing.channel = match prefs.channel {
            OtaChannelDto::Stable => UpdateChannel::Stable,
            OtaChannelDto::Prerelease => UpdateChannel::Prerelease,
        };
        existing.auto_check = prefs.auto_check;
        existing.auto_download = prefs.auto_download;
        existing.auto_apply_when_idle = prefs.auto_apply;
        existing.auto_update_plugins = prefs.auto_update_plugins;
        existing.auto_update_skills = prefs.auto_update_skills;
        if let Some(driver) = guard.driver.as_mut() {
            driver.set_prefs(existing).map_err(ota_err)?;
        } else {
            existing.save_to_dirs(&self.dirs).map_err(ota_err)?;
        }
        let snap = self.snapshot_locked(&guard, None);
        Ok(snap)
    }

    pub(crate) async fn check(
        &self,
        shared: &Arc<Shared>,
        manual: bool,
    ) -> Result<OtaCheckResponse, AdminError> {
        let _op = self.op_lock.lock().await;
        let _ = self.sync_prefs_from_disk();
        let (config, cache_path, client, checking_snap) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let client = guard
                .client
                .clone()
                .or_else(|| build_http_client(&self.dirs).ok())
                .ok_or_else(|| ota_err(OtaError::Http("无法创建 OTA HTTP 客户端".into())))?;
            let Some(driver) = guard.driver.as_mut() else {
                return Err(ota_err(OtaError::Io("无法定位当前程序路径".into())));
            };
            let (config, cache_path) = driver.begin_check().map_err(ota_err)?;
            let snap = self.snapshot_locked(&guard, None);
            (config, cache_path, client, snap)
        };
        shared.emit(
            "ota.updated",
            zenpie_x::json::to_value(&checking_snap).unwrap_or_default(),
        );
        let raw_res = check_latest_cached(&client, &config, &cache_path, manual).await;
        let (res, snapshot) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(driver) = guard.driver.as_mut() else {
                return Err(ota_err(OtaError::Io("无法定位当前程序路径".into())));
            };
            let recorded = driver.record_check_outcome(raw_res, manual);
            let snap = self.snapshot_locked(&guard, None);
            (recorded, snap)
        };
        let notice = match &res {
            Ok(Some(offer)) => Some(format!(
                "发现新版本 v{}",
                offer.version.trim_start_matches('v')
            )),
            Ok(None) => Some("当前已是最新版本".into()),
            Err(e) => Some(e.to_string()),
        };
        shared.emit(
            "ota.updated",
            zenpie_x::json::to_value(&snapshot).unwrap_or_default(),
        );
        if let Err(e) = res
            && manual
        {
            return Err(ota_err(e));
        }
        Ok(OtaCheckResponse { snapshot, notice })
    }

    pub(crate) async fn download(
        &self,
        shared: &Arc<Shared>,
        offer_val: zenpie_x::json::Value,
    ) -> Result<OtaSnapshotDto, AdminError> {
        self.download_inner(shared, offer_val, true).await
    }

    async fn download_inner(
        &self,
        shared: &Arc<Shared>,
        offer_val: zenpie_x::json::Value,
        manual: bool,
    ) -> Result<OtaSnapshotDto, AdminError> {
        let _op = self.op_lock.lock().await;
        let _ = self.sync_prefs_from_disk();
        let offer: ReleaseOffer = zenpie_x::json::from_value(offer_val).map_err(|e| {
            AdminError::new(
                StatusCode::BAD_REQUEST,
                "invalid_offer",
                format!("更新信息无效：{e}"),
            )
        })?;
        let (prep, client, initial_snap) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let client = guard
                .client
                .clone()
                .or_else(|| build_http_client(&self.dirs).ok())
                .ok_or_else(|| ota_err(OtaError::Http("无法创建 OTA HTTP 客户端".into())))?;
            let Some(driver) = guard.driver.as_mut() else {
                return Err(ota_err(OtaError::Io("无法定位当前程序路径".into())));
            };
            let prep = driver.begin_download(&offer, manual).map_err(ota_err)?;
            let snap = self.snapshot_locked(&guard, None);
            (prep, client, snap)
        };
        shared.emit(
            "ota.updated",
            zenpie_x::json::to_value(&initial_snap).unwrap_or_default(),
        );
        let (config, data_dir, target_dir) = match prep {
            DownloadPrep::AlreadyReady(_) => return Ok(initial_snap),
            DownloadPrep::Proceed {
                config,
                data_dir,
                target_dir,
            } => (config, data_dir, target_dir),
        };
        let shared_cb = Arc::clone(shared);
        let version = offer.version.clone();
        let last_emit = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let last_emit_cb = Arc::clone(&last_emit);
        let raw_res = download_and_stage_with_progress(
            &client,
            &config,
            &offer,
            &data_dir,
            &target_dir,
            move |downloaded, total| {
                let now_ms = zenpie_x::now_unix_ms();
                let prev = last_emit_cb.load(std::sync::atomic::Ordering::Relaxed);
                if prev == 0 || now_ms.saturating_sub(prev) >= 150 || total == Some(downloaded) {
                    last_emit_cb.store(now_ms, std::sync::atomic::Ordering::Relaxed);
                    let snap = {
                        let mut guard = shared_cb
                            .ota
                            .inner
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        if let Some(driver) = guard.driver.as_mut() {
                            driver.record_download_progress(&version, downloaded, total);
                        }
                        shared_cb.ota.snapshot_locked(&guard, None)
                    };
                    shared_cb.emit(
                        "ota.updated",
                        zenpie_x::json::to_value(&snap).unwrap_or_default(),
                    );
                }
            },
        )
        .await;
        let (res, snapshot) = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(driver) = guard.driver.as_mut() else {
                return Err(ota_err(OtaError::Io("无法定位当前程序路径".into())));
            };
            let finished = driver.finish_download(raw_res, manual);
            let snap = self.snapshot_locked(&guard, None);
            (finished, snap)
        };
        shared.emit(
            "ota.updated",
            zenpie_x::json::to_value(&snapshot).unwrap_or_default(),
        );
        res.map_err(ota_err)?;
        Ok(snapshot)
    }

    pub(crate) async fn apply(
        &self,
        shared: &Arc<Shared>,
        relaunch_mode: Option<&str>,
    ) -> Result<zenpie_x::json::Value, AdminError> {
        self.apply_inner(shared, relaunch_mode, true).await
    }

    fn emit_updated(&self, shared: &Shared) {
        let snapshot = self.snapshot();
        shared.emit(
            "ota.updated",
            zenpie_x::json::to_value(&snapshot).unwrap_or_default(),
        );
    }

    async fn apply_inner(
        &self,
        shared: &Arc<Shared>,
        relaunch_mode: Option<&str>,
        manual: bool,
    ) -> Result<zenpie_x::json::Value, AdminError> {
        let _op = self.op_lock.lock().await;
        let Some(exe) = self.current_exe.clone() else {
            return Err(ota_err(OtaError::Io("无法定位当前程序路径".into())));
        };
        let (current_version, channel) = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(driver) = guard.driver.as_ref() else {
                return Err(ota_err(OtaError::Io("OTA 控制器未初始化".into())));
            };
            (
                driver.config().current_version.clone(),
                driver.config().channel,
            )
        };
        let verify_data = self.dirs.data.clone();
        let verify_exe = exe.clone();
        let verified = tokio::task::spawn_blocking(move || {
            zenpie_x::ota::OtaMachine::verify_staged_manifest(
                &verify_data,
                &current_version,
                &verify_exe,
                channel,
            )
        })
        .await
        .ok()
        .flatten();
        let (manifest_path, mut manifest) = match verified {
            Some(prepared) => (prepared.manifest_path, prepared.manifest),
            None => {
                if !manual {
                    {
                        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(driver) = guard.driver.as_mut() {
                            driver.reload_from_disk();
                        }
                    }
                    self.emit_updated(shared);
                }
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "not_ready",
                    "尚未准备好已验证的更新包",
                ));
            }
        };
        let relaunch_args = match relaunch_mode {
            Some("gui") => vec!["--gui".to_string()],
            Some("tray") => vec!["--tray".to_string()],
            _ => {
                let runtime_dir = self.dirs.runtime.clone();
                let peer_args = tokio::task::spawn_blocking(move || {
                    detect_active_desktop_relaunch_args(&runtime_dir)
                })
                .await
                .ok()
                .flatten();
                peer_args.unwrap_or_else(|| {
                    self.relaunch_args
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone()
                })
            }
        };
        if !relaunch_args.is_empty() {
            manifest.relaunch_args = relaunch_args;
            if let Ok(bytes) = zenpie_x::json::to_vec_pretty(&manifest) {
                let _ = zenpie_x::atomic_write(&manifest_path, &bytes);
            }
        }
        let update_dir = self.dirs.data.join("update");
        let Some(lock) = OtaLock::try_acquire(&update_dir) else {
            return Err(AdminError::new(
                StatusCode::CONFLICT,
                "ota_busy",
                "另一个更新任务正在执行",
            ));
        };
        let wait_pids = vec![std::process::id()];
        let armed = match zenpie_x::ota::replace::spawn_apply_helper(
            &self.dirs.data,
            Some(&self.dirs.runtime),
            &manifest_path,
            &exe,
            &wait_pids,
            true,
            true,
        ) {
            Ok(armed) => armed,
            Err(e) => {
                if !manual {
                    {
                        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(driver) = guard.driver.as_mut() {
                            driver.record_auto_failure(&e);
                        }
                    }
                    self.emit_updated(shared);
                }
                return Err(ota_err(e));
            }
        };
        armed.keep_until_exit();
        lock.keep_until_exit();
        shared.emit("ota.applying", json!({"version": manifest.version}));
        shared.request_shutdown();
        Ok(json!({"ok": true, "version": manifest.version}))
    }
}

fn build_http_client(dirs: &Dirs) -> Result<HttpClient, OtaError> {
    let net_cfg = load_network_config(dirs).unwrap_or_default();
    http_client_with_network_config(&[], &net_cfg)
        .or_else(|_| http_client_with_network_config(&[], &NetworkConfig::default()))
}

fn ota_err(e: OtaError) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "ota_error", e.to_string())
}

fn snapshot_from_parts(
    prefs: UpdatePreferences,
    status: OtaStatus,
    auto_disabled: bool,
    external_manager: Option<String>,
) -> OtaSnapshotDto {
    let channel = match prefs.channel {
        UpdateChannel::Stable => OtaChannelDto::Stable,
        UpdateChannel::Prerelease => OtaChannelDto::Prerelease,
    };
    let download_progress = match &status.phase {
        OtaPhase::Downloading {
            downloaded_bytes,
            total_bytes,
            ..
        } => Some((*downloaded_bytes, *total_bytes)),
        _ => None,
    };
    let topbar_hint = match &status.phase {
        OtaPhase::Available => status
            .offer
            .as_ref()
            .map(|o| format!("发现新版本 v{}", o.version.trim_start_matches('v'))),
        OtaPhase::Downloading { version, .. } => {
            Some(format!("正在下载 v{}…", version.trim_start_matches('v')))
        }
        OtaPhase::Ready { version, .. } => Some(format!(
            "新版本 v{} 已就绪",
            version.trim_start_matches('v')
        )),
        OtaPhase::Applying { version } => {
            Some(format!("正在应用 v{}…", version.trim_start_matches('v')))
        }
        _ => None,
    };
    let state_json = match &status.phase {
        OtaPhase::Idle => json!({"kind": "idle"}),
        OtaPhase::Checking => json!({"kind": "checking"}),
        OtaPhase::UpToDate => json!({"kind": "up_to_date"}),
        OtaPhase::Available => json!({"kind": "available", "offer": status.offer}),
        OtaPhase::Downloading {
            version,
            downloaded_bytes,
            total_bytes,
        } => json!({
            "kind": "downloading",
            "version": version,
            "downloaded_bytes": downloaded_bytes,
            "total_bytes": total_bytes,
        }),
        OtaPhase::Ready { version, sha256 } => json!({
            "kind": "ready",
            "version": version,
            "sha256": sha256,
        }),
        OtaPhase::Applying { version } => json!({"kind": "applying", "version": version}),
        OtaPhase::ManagedExternally { manager } => {
            json!({"kind": "managed_externally", "manager": manager})
        }
        OtaPhase::Failed { message } => json!({"kind": "failed", "message": message}),
    };
    OtaSnapshotDto {
        prefs: OtaPreferencesDto {
            channel,
            auto_check: prefs.auto_check,
            auto_download: prefs.auto_download,
            auto_apply: prefs.auto_apply_when_idle,
            auto_update_plugins: prefs.auto_update_plugins,
            auto_update_skills: prefs.auto_update_skills,
        },
        state: state_json,
        status: zenpie_x::json::to_value(&status).unwrap_or_default(),
        topbar_hint,
        auto_disabled,
        external_manager,
        download_progress,
    }
}

fn ipc_peer_alive(runtime_dir: &std::path::Path, peer_name: &str) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime_dir, peer_name);
    zenpie_x::ipc::call_blocking_ok(&ep, br#"{"cmd":"ping"}"#, Duration::from_millis(200))
}

fn detect_active_desktop_relaunch_args(runtime_dir: &std::path::Path) -> Option<Vec<String>> {
    if ipc_peer_alive(runtime_dir, "zenpie-tray") {
        Some(vec!["--tray".to_string()])
    } else if ipc_peer_alive(runtime_dir, "zenpie-gui") {
        Some(vec!["--gui".to_string()])
    } else {
        None
    }
}

fn gui_peer_is_busy(runtime_dir: &std::path::Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime_dir, "zenpie-gui");
    let Ok(bytes) =
        zenpie_x::ipc::call_blocking(&ep, br#"{"cmd":"status"}"#, Duration::from_millis(250))
    else {
        return false;
    };
    let Ok(val) = zenpie_x::json::from_slice::<zenpie_x::json::Value>(&bytes) else {
        return false;
    };
    val.get("ok")
        .and_then(|o| o.get("ui_busy"))
        .and_then(zenpie_x::json::Value::as_bool)
        .unwrap_or(false)
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

async fn run_auto_check_and_download(shared: &Arc<Shared>) {
    let prefs = shared.ota.sync_prefs_from_disk();
    if prefs.auto_check {
        let skip_check = {
            let guard = shared
                .ota
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard.driver.as_ref().is_some_and(|d| {
                matches!(
                    d.status().phase,
                    OtaPhase::Checking
                        | OtaPhase::Downloading { .. }
                        | OtaPhase::Applying { .. }
                        | OtaPhase::ManagedExternally { .. }
                )
            })
        };
        if !skip_check {
            let _ = shared.ota.check(shared, false).await;
        }
    }
    let prefs = shared.ota.sync_prefs_from_disk();
    let offer = {
        let guard = shared
            .ota
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.driver.as_ref().and_then(|d| {
            if matches!(d.status().phase, OtaPhase::Available) {
                d.status()
                    .offer
                    .as_ref()
                    .filter(|o| d.can_auto_attempt(&o.version))
                    .cloned()
            } else {
                None
            }
        })
    };
    if prefs.should_auto_download()
        && let Some(offer) = offer
        && let Ok(val) = zenpie_x::json::to_value(offer)
    {
        let _ = shared.ota.download_inner(shared, val, false).await;
    }
}

pub(crate) async fn background_ota_loop(shared: Arc<Shared>, mut shutdown: watch::Receiver<bool>) {
    if shared.ota.auto_disabled {
        wait_shutdown(&mut shutdown).await;
        return;
    }
    let mut check_tick = tokio::time::interval_at(
        tokio::time::Instant::now() + STARTUP_CHECK_DELAY,
        PERIODIC_CHECK_INTERVAL,
    );
    check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut idle_tick = tokio::time::interval(IDLE_POLL_INTERVAL);
    idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = wait_shutdown(&mut shutdown) => break,
            _ = check_tick.tick() => {
                run_auto_check_and_download(&shared).await;
            }
            () = shared.ota.wake.notified() => {
                run_auto_check_and_download(&shared).await;
            }
            _ = idle_tick.tick() => {
                let (ready, can_attempt) = {
                    let guard = shared.ota.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    let ready = guard
                        .driver
                        .as_ref()
                        .and_then(|d| match &d.status().phase {
                            OtaPhase::Ready { version, .. } => Some(version.clone()),
                            _ => None,
                        });
                    let can_attempt = ready
                        .as_deref()
                        .is_some_and(|v| guard.driver.as_ref().is_some_and(|d| d.can_auto_attempt(v)));
                    (ready, can_attempt)
                };
                if ready.is_none() || !can_attempt {
                    continue;
                }
                let prefs = shared.ota.sync_prefs_from_disk();
                if !prefs.auto_apply_when_idle {
                    continue;
                }
                let ui_busy = if shared.local_host_enabled {
                    let runtime = shared.dirs.runtime.clone();
                    tokio::task::spawn_blocking(move || gui_peer_is_busy(&runtime))
                        .await
                        .unwrap_or(false)
                } else {
                    false
                };
                let ok = should_auto_apply_when_idle(IdleAutoUpdateCheck {
                    auto_disabled: shared.ota.auto_disabled,
                    auto_apply_when_idle: prefs.auto_apply_when_idle,
                    apply_in_progress: false,
                    gateway_active_requests: shared.active_requests(),
                    gateway_idle_secs: shared.idle_secs(),
                    grace_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
                    ui_busy,
                });
                if ok && shared.ota.apply_inner(&shared, None, false).await.is_ok() {
                    break;
                }
            }
        }
    }
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::OTA_STATUS, get(status_route))
        .route(paths::OTA_PREFS, put(prefs_route))
        .route(paths::OTA_CHECK, post(check_route))
        .route(paths::OTA_DOWNLOAD, post(download_route))
        .route(paths::OTA_APPLY, post(apply_route))
}

async fn status_route(State(s): State<Arc<Shared>>) -> Json<OtaSnapshotDto> {
    Json(s.ota.snapshot())
}

async fn prefs_route(
    State(s): State<Arc<Shared>>,
    Json(req): Json<OtaPreferencesDto>,
) -> AdminResult<OtaSnapshotDto> {
    let snap = s.ota.set_prefs(req)?;
    s.emit(
        "ota.updated",
        zenpie_x::json::to_value(&snap).unwrap_or_default(),
    );
    if snap.prefs.auto_check || snap.prefs.auto_download || snap.prefs.auto_apply {
        s.ota.notify_wake();
    }
    if snap.prefs.auto_update_plugins {
        s.plugin_sync_wake.notify_one();
    }
    if snap.prefs.auto_update_skills {
        s.skills_sync_wake.notify_one();
    }
    Ok(Json(snap))
}

async fn check_route(State(s): State<Arc<Shared>>) -> AdminResult<OtaCheckResponse> {
    Ok(Json(s.ota.check(&s, true).await?))
}

async fn download_route(
    State(s): State<Arc<Shared>>,
    Json(req): Json<OtaDownloadRequest>,
) -> AdminResult<OtaSnapshotDto> {
    Ok(Json(s.ota.download(&s, req.offer).await?))
}

async fn apply_route(
    State(s): State<Arc<Shared>>,
    Json(req): Json<OtaApplyRequest>,
) -> AdminResult<zenpie_x::json::Value> {
    Ok(Json(s.ota.apply(&s, req.relaunch_mode.as_deref()).await?))
}
