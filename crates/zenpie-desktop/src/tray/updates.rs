//! Tray OTA update check/download/verify/apply flow and safe local plugin updates.

use std::time::{Duration, Instant};

use zenpie_x::ota::{MAX_AUTO_APPLY_FAILURES, UpdateState, auto_apply_backoff};

use crate::plugins::PluginCenter;
use crate::tray_memory::collect_allocator_memory;
use crate::updater::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, DesktopUpdater, IdleAutoUpdateCheck, OtaApplyLock,
    UpdatePreferences, is_ota_apply_in_progress, should_auto_apply_when_idle,
};

use super::snapshot::{open_local_host_refreshed, probe_local_admin};
use super::worker::SyncWorker;
use super::{TrayUpdatePhase, format_tray_plugin_update_notice};

/// 托盘后台空闲态（主窗口隐藏到托盘）定时检查软件更新周期（1 小时；命中 6 小时 ETag 缓存时零拉网）。
pub(super) const TRAY_PERIODIC_OTA_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

fn tray_backoff_deadline(
    guard: &crate::updater::IdleAutoUpdateGuard,
) -> Option<tokio::time::Instant> {
    if guard.is_paused_non_retryable() || guard.consecutive_failures() >= MAX_AUTO_APPLY_FAILURES {
        return None;
    }
    let delay = auto_apply_backoff(guard.consecutive_failures());
    if delay.is_zero() {
        None
    } else {
        Some(tokio::time::Instant::now() + delay)
    }
}

impl SyncWorker {
    pub(super) fn record_initial_update_state(&mut self, u: DesktopUpdater, state: UpdateState) {
        match state {
            UpdateState::Ready(prep) => {
                let ver = prep.version;
                self.store.update(|s| {
                    s.summary.update_version = Some(ver.clone());
                    s.update_phase = TrayUpdatePhase::Ready { version: ver };
                });
                self.updater = Some(u);
                (self.on_changed)();
            }
            UpdateState::Available(offer) => {
                let ver = offer.version;
                self.store.update(|s| s.summary.update_version = Some(ver));
                self.updater = Some(u);
                (self.on_changed)();
            }
            _ => {}
        }
    }

    fn take_refreshed_updater(&mut self) -> Option<DesktopUpdater> {
        let mut u = self
            .updater
            .take()
            .or_else(|| DesktopUpdater::for_current_process_dirs(self.dirs.clone()).ok())?;
        let _ = u.refresh_http_client();
        Some(u)
    }

    fn mark_checking_updates(&self) {
        self.store.update(|s| {
            s.checking_updates = true;
            s.update_phase = TrayUpdatePhase::Checking;
            s.status_notice = Some("正在检查更新…".into());
        });
        (self.on_changed)();
    }

    fn report_updater_disabled(&self) {
        self.store.update(|s| {
            s.checking_updates = false;
            s.update_phase = TrayUpdatePhase::Failed("当前构建未启用自动更新".into());
            s.status_notice = Some("当前构建未启用自动更新".into());
        });
    }

    fn report_update_check_failed(&self, msg: String) {
        self.store.update(|s| {
            s.checking_updates = false;
            s.update_phase = TrayUpdatePhase::Failed(msg.clone());
            s.status_notice = Some(format!("检查更新失败：{msg}"));
        });
    }

    async fn run_safe_plugin_updates(&mut self) -> String {
        if self.admin.is_none() {
            self.admin = probe_local_admin(&self.dirs).await;
        }
        let Some((client, _)) = self.admin.as_ref() else {
            return "当前已是最新版本".into();
        };
        if self.host.is_none() {
            self.host = open_local_host_refreshed(&self.dirs).await;
        }
        let center = PluginCenter::new(
            client.clone(),
            self.host.clone(),
            self.dirs.data.clone(),
            self.dirs.cache.clone(),
        );
        if let Err(err) = center.sync_catalog(None, true, false).await {
            tracing::warn!("tray plugin catalog sync failed: {err}");
            return "应用已是最新（插件来源刷新失败，请检查网络或代理）".into();
        }
        match center.batch_update_unchanged_local().await {
            Ok(outcome) => format_tray_plugin_update_notice(&outcome),
            Err(err) => {
                tracing::warn!("tray safe plugin update failed: {err}");
                "应用已是最新（常规插件更新检查失败）".into()
            }
        }
    }

    async fn finish_up_to_date_check(&mut self) {
        let notice = self.run_safe_plugin_updates().await;
        self.store.update(|s| {
            s.checking_updates = false;
            s.update_phase = TrayUpdatePhase::Idle;
            s.summary.update_version = None;
            s.status_notice = Some(notice);
        });
        self.updater = None;
        if self.is_idle() {
            collect_allocator_memory();
        }
    }

    pub(super) fn refresh_cached_update_prefs(&mut self) -> UpdatePreferences {
        let prefs = UpdatePreferences::load_from_dirs(&self.dirs);
        self.cached_update_prefs = Some(prefs.clone());
        prefs
    }

    pub(super) fn next_idle_ota_deadline(&self) -> Option<tokio::time::Instant> {
        self.next_idle_ota_deadline_with(DesktopUpdater::auto_disabled())
    }

    fn next_idle_ota_deadline_with(&self, auto_disabled: bool) -> Option<tokio::time::Instant> {
        if !self.is_idle() || auto_disabled || is_ota_apply_in_progress() {
            return None;
        }
        if self.store.read(|s| s.update_phase.is_busy()) {
            return None;
        }
        if self.idle_ota_guard.is_paused_non_retryable()
            || self.idle_ota_guard.consecutive_failures() >= MAX_AUTO_APPLY_FAILURES
        {
            return None;
        }
        let prefs = self.cached_update_prefs.as_ref()?;
        if !prefs.auto_check || !prefs.auto_apply_when_idle {
            return None;
        }
        let has_candidate = match self.updater.as_ref() {
            Some(u) => matches!(u.state(), UpdateState::Available(_) | UpdateState::Ready(_)),
            None => self.store.read(|s| s.summary.update_version.is_some()),
        };
        if !has_candidate {
            return None;
        }
        Some(
            self.idle_ota_earliest_at
                .unwrap_or_else(tokio::time::Instant::now),
        )
    }

    async fn query_tray_local_gateway_idle(&mut self) -> Option<(u64, u64)> {
        if self.user_paused {
            return Some((0, DEFAULT_IDLE_AUTO_UPDATE_SECS));
        }
        if self.admin.is_none() {
            self.admin = probe_local_admin(&self.dirs).await;
        }
        let (client, _) = self.admin.as_ref()?;
        let st = tokio::time::timeout(Duration::from_secs(3), client.status())
            .await
            .ok()?
            .ok()?;
        Some((st.active_requests, st.idle_secs))
    }

    /// 托盘纯空闲态（主窗口与悬浮窗均已关闭）定时检查更新：命中 6 小时本地缓存时零网络请求。
    pub(super) async fn handle_periodic_ota_check(&mut self) {
        if !self.is_idle() || DesktopUpdater::auto_disabled() || is_ota_apply_in_progress() {
            return;
        }
        if self.store.read(|s| s.update_phase.is_busy()) {
            return;
        }
        let prefs = self.refresh_cached_update_prefs();
        if !prefs.auto_check {
            return;
        }
        let Some(mut u) = self.take_refreshed_updater() else {
            return;
        };
        if u.prefs() != &prefs {
            let _ = u.set_prefs(prefs.clone());
        }
        let _ = u.hydrate_from_shared_or_staged();
        if !matches!(
            u.state(),
            UpdateState::Available(_) | UpdateState::Ready(_) | UpdateState::Downloading { .. }
        ) {
            let _ = u.check_cached(false).await;
        }
        let state = u.state().clone();
        self.record_initial_update_state(u, state);
        if self.idle_ota_guard.consecutive_failures() == 0 {
            self.idle_ota_earliest_at = None;
        }
    }

    /// 托盘纯空闲态下检查网关是否已连续空闲 60 秒；满足条件时自动下载校验并静默以
    /// `--gui --minimized` 重启更新（绝不意外弹出主窗口）。
    pub(super) async fn handle_idle_auto_apply(&mut self) {
        self.handle_idle_auto_apply_with(DesktopUpdater::auto_disabled())
            .await;
    }

    async fn handle_idle_auto_apply_with(&mut self, auto_disabled: bool) {
        let prefs = self.refresh_cached_update_prefs();
        if !self.is_idle()
            || auto_disabled
            || is_ota_apply_in_progress()
            || !prefs.auto_check
            || !prefs.auto_apply_when_idle
        {
            return;
        }
        let grace = Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS);
        let Some(mut u) = self.take_refreshed_updater() else {
            self.idle_ota_earliest_at =
                Some(tokio::time::Instant::now() + TRAY_PERIODIC_OTA_CHECK_INTERVAL);
            return;
        };
        if u.prefs() != &prefs {
            let _ = u.set_prefs(prefs.clone());
        }
        let _ = u.hydrate_from_shared_or_staged();
        if !u.is_ready() {
            let _ = u.hydrate_staged_from_disk();
        }

        let now = Instant::now();
        if let UpdateState::Available(offer) = u.state().clone() {
            if !self.idle_ota_guard.can_attempt(&offer.version, now) {
                self.idle_ota_earliest_at = tray_backoff_deadline(&self.idle_ota_guard);
                self.updater = Some(u);
                return;
            }
            let ver = offer.version.clone();
            match u.download_and_arm(offer).await {
                Ok(prep) => {
                    let ready_ver = prep.version.clone();
                    self.store.update(|s| {
                        s.summary.update_version = Some(ready_ver.clone());
                        s.update_phase = TrayUpdatePhase::Ready { version: ready_ver };
                    });
                    (self.on_changed)();
                    // Yield back to the event loop once so any queued SetIdle(false) / OpenMain
                    // command is processed first, then re-evaluate on the exact remaining grace.
                    self.idle_ota_earliest_at = Some(tokio::time::Instant::now());
                    self.updater = Some(u);
                    return;
                }
                Err(err) => {
                    self.idle_ota_guard
                        .record_failure(&ver, &err, Instant::now());
                    self.idle_ota_earliest_at = tray_backoff_deadline(&self.idle_ota_guard);
                    tracing::warn!(version = %ver, "托盘后台自动下载更新失败：{err}");
                    self.updater = Some(u);
                    return;
                }
            }
        }

        let UpdateState::Ready(prep) = u.state().clone() else {
            if matches!(u.state(), UpdateState::Idle | UpdateState::UpToDate) {
                self.store.update(|s| s.summary.update_version = None);
            }
            self.updater = Some(u);
            return;
        };
        let ver = prep.version.clone();
        if !self.idle_ota_guard.can_attempt(&ver, Instant::now()) {
            self.idle_ota_earliest_at = tray_backoff_deadline(&self.idle_ota_guard);
            self.updater = Some(u);
            return;
        }

        let Some((active, idle_secs)) = self.query_tray_local_gateway_idle().await else {
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
            self.updater = Some(u);
            return;
        };
        let check = IdleAutoUpdateCheck {
            auto_disabled,
            auto_check: prefs.auto_check,
            auto_apply_when_idle: prefs.auto_apply_when_idle,
            apply_in_progress: is_ota_apply_in_progress(),
            gateway_active_requests: active,
            gateway_idle_secs: idle_secs,
            grace_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
            ui_busy: !self.is_idle(),
        };
        if !should_auto_apply_when_idle(check) {
            let remaining = if active > 0 {
                grace
            } else {
                Duration::from_secs(
                    DEFAULT_IDLE_AUTO_UPDATE_SECS
                        .saturating_sub(idle_secs)
                        .max(1),
                )
            };
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + remaining);
            self.updater = Some(u);
            return;
        }

        let Some(apply_lock) = OtaApplyLock::try_acquire() else {
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
            self.updater = Some(u);
            return;
        };
        // 二次复核网关空闲态，关闭竞态窗口。
        let Some((recheck_active, recheck_idle)) = self.query_tray_local_gateway_idle().await
        else {
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
            self.updater = Some(u);
            return;
        };
        if !self.is_idle() || recheck_active > 0 || recheck_idle < DEFAULT_IDLE_AUTO_UPDATE_SECS {
            let remaining = if recheck_active > 0 || !self.is_idle() {
                grace
            } else {
                Duration::from_secs(
                    DEFAULT_IDLE_AUTO_UPDATE_SECS
                        .saturating_sub(recheck_idle)
                        .max(1),
                )
            };
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + remaining);
            self.updater = Some(u);
            return;
        }

        self.stream = None;
        self.admin = None;
        match u.restart_to_apply_with_mode(None, true).await {
            Ok(armed) => {
                armed.keep_until_exit();
                apply_lock.keep_until_exit();
                tracing::info!(
                    version = %ver,
                    idle_secs = recheck_idle,
                    "托盘后台检测到网关连续空闲，静默重启并更新至新版本"
                );
                self.updater = Some(u);
                if let Some(cb) = self.on_quit_for_update.as_deref() {
                    cb();
                }
            }
            Err(err) => {
                self.idle_ota_guard
                    .record_failure(&ver, &err, Instant::now());
                self.idle_ota_earliest_at = tray_backoff_deadline(&self.idle_ota_guard);
                tracing::warn!(version = %ver, "托盘空闲自动重启更新失败，已进入退避：{err}");
                self.updater = Some(u);
            }
        }
    }

    pub(super) async fn handle_update_now(&mut self) {
        self.idle_ota_guard.reset();
        if self.store.read(|s| s.update_phase.is_busy()) {
            return;
        }
        let Some(mut u) = self.take_refreshed_updater() else {
            self.report_updater_disabled();
            (self.on_changed)();
            return;
        };
        let _ = u.hydrate_from_shared_or_staged();

        // 1. Resolve target offer or ready package (reusing cached discovery without re-checking).
        let mut ready_version = match u.state() {
            UpdateState::Ready(prep) => Some(prep.version.clone()),
            _ => None,
        };
        let mut offer_to_download = match u.state() {
            UpdateState::Available(offer) => Some(offer.clone()),
            _ => None,
        };

        if ready_version.is_none() && offer_to_download.is_none() {
            self.mark_checking_updates();
            match u.check_cached(true).await.clone() {
                UpdateState::Available(offer) => {
                    offer_to_download = Some(offer);
                }
                UpdateState::Ready(prep) => {
                    ready_version = Some(prep.version);
                }
                UpdateState::UpToDate => {
                    self.finish_up_to_date_check().await;
                    (self.on_changed)();
                    return;
                }
                UpdateState::Failed(msg) => {
                    self.report_update_check_failed(msg);
                    self.updater = Some(u);
                    (self.on_changed)();
                    return;
                }
                _ => {
                    self.store.update(|s| {
                        s.checking_updates = false;
                        s.update_phase = TrayUpdatePhase::Idle;
                    });
                    self.updater = Some(u);
                    (self.on_changed)();
                    return;
                }
            }
        }

        // 2. Download, verify (4x SHA-256), and stage if not already ready on disk.
        if ready_version.is_none()
            && let Some(offer) = offer_to_download
        {
            let ver = offer.version.clone();
            self.store.update(|s| {
                s.checking_updates = true;
                s.summary.update_version = Some(ver.clone());
                s.update_phase = TrayUpdatePhase::Downloading {
                    version: ver.clone(),
                };
                s.status_notice = Some(format!("正在下载并校验 v{ver}…"));
            });
            (self.on_changed)();
            match u.download_and_arm(offer).await {
                Ok(prep) => {
                    ready_version = Some(prep.version.clone());
                }
                Err(err) => {
                    self.store.update(|s| {
                        s.checking_updates = false;
                        s.update_phase = TrayUpdatePhase::Failed(err.to_string());
                        s.status_notice = Some(format!("下载 v{ver} 失败：{err}"));
                    });
                    self.updater = Some(u);
                    (self.on_changed)();
                    return;
                }
            }
        }

        // 3. Drain local `zenpie`, cancel background helper, arm single `--relaunch` helper,
        //    and signal `main.rs` to quit cleanly so the swap & relaunch runs immediately.
        if let Some(ver) = ready_version {
            let Some(apply_lock) = OtaApplyLock::try_acquire() else {
                self.updater = Some(u);
                return;
            };
            self.store.update(|s| {
                s.checking_updates = true;
                s.summary.update_version = Some(ver.clone());
                s.update_phase = TrayUpdatePhase::Applying {
                    version: ver.clone(),
                };
                s.status_notice = Some(format!("正在重启并更新 v{ver}…"));
            });
            (self.on_changed)();
            self.stream = None;
            self.admin = None;
            match u.restart_to_apply(None).await {
                Ok(armed) => {
                    armed.keep_until_exit();
                    apply_lock.keep_until_exit();
                    self.store.update(|s| {
                        s.checking_updates = false;
                        s.update_phase = TrayUpdatePhase::Ready {
                            version: ver.clone(),
                        };
                        s.status_notice = Some(format!("正在重启以应用 v{ver}…"));
                    });
                    self.updater = Some(u);
                    (self.on_changed)();
                    if let Some(cb) = self.on_quit_for_update.as_deref() {
                        cb();
                    }
                    return;
                }
                Err(err) => {
                    self.store.update(|s| {
                        s.checking_updates = false;
                        s.update_phase = TrayUpdatePhase::Ready {
                            version: ver.clone(),
                        };
                        s.status_notice = Some(format!(
                            "v{ver} 已下载完成，自动重启失败（重启即可生效）：{err}"
                        ));
                    });
                    (self.on_changed)();
                }
            }
        }
        self.updater = Some(u);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use zenpie_x::dirs::Dirs;
    use zenpie_x::ota::{AssetFamily, OtaConfig, OtaError};

    use super::*;
    use crate::tray::worker::SyncCommand;
    use crate::tray::{TraySnapshot, TrayStore};

    fn make_idle_worker(dirs: Dirs) -> SyncWorker {
        SyncWorker::new(
            TrayStore::new(TraySnapshot::default()),
            dirs,
            true,
            true,
            Arc::new(|| {}),
            None,
        )
    }

    #[test]
    fn idle_ota_deadline_parks_on_failed_or_idle_updater_and_preserves_future_backoff() {
        let _guard = crate::updater::OTA_APPLY_TEST_GUARD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let tmp = tempfile::tempdir().expect("tempdir");
            let dirs = Dirs::under(tmp.path());
            dirs.ensure().expect("dirs");
            let exe = tmp.path().join("bin/zenpie.exe");
            let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
            cfg.api_base = "https://tray-idle-guard-test.invalid/repos/zenpie".into();

            let mut worker = make_idle_worker(dirs.clone());
            worker.store.update(|s| {
                s.summary.update_version = Some("99.0.0".into());
            });

            // 1. Updater in Failed state must NOT schedule an immediate idle OTA wakeup even when
            //    summary.update_version is still populated and consecutive_failures < MAX.
            let mut failed_updater =
                DesktopUpdater::new_with_dirs(cfg.clone(), dirs.clone(), exe.clone())
                    .expect("updater");
            failed_updater.apply_check_result(Err(OtaError::Http("transient".into())));
            worker.idle_ota_guard.record_failure(
                "99.0.0",
                &OtaError::Http("transient".into()),
                Instant::now(),
            );
            worker.updater = Some(failed_updater);
            assert!(
                worker.next_idle_ota_deadline_with(false).is_none(),
                "Failed updater must park instead of spinning in handle_idle_auto_apply"
            );

            // 2. Updater in Idle / UpToDate state must also return None even if summary.update_version is set.
            let mut up_to_date =
                DesktopUpdater::new_with_dirs(cfg, dirs.clone(), exe).expect("updater");
            up_to_date.apply_check_result(Ok(None));
            worker.updater = Some(up_to_date);
            assert!(
                worker.next_idle_ota_deadline_with(false).is_none(),
                "UpToDate updater must not trigger idle auto-apply"
            );

            // 3. When updater is None with a stale summary.update_version, one handle_idle_auto_apply
            //    call clears stale state / installs Idle updater without writing update prefs to disk,
            //    and subsequent next_idle_ota_deadline returns None (no tight loop).
            worker.updater = None;
            worker.idle_ota_guard.reset();
            worker.idle_ota_earliest_at = None;
            assert!(worker.next_idle_ota_deadline_with(false).is_some());
            worker.handle_idle_auto_apply_with(false).await;
            assert!(
                worker.next_idle_ota_deadline_with(false).is_none(),
                "stale update_version with no staged/shared offer must park after single check"
            );
            assert!(
                worker.store.read(|s| s.summary.update_version.is_none()),
                "stale summary.update_version must be cleared when updater resolves to Idle/UpToDate"
            );
            assert!(
                !dirs.config.join(zenpie_x::ota::UPDATE_PREFS_FILE).exists(),
                "unchanged UpdatePreferences must not rewrite update-prefs.json on every idle check"
            );

            // 4. SetIdle(true) must preserve an active future backoff deadline instead of wiping it.
            let future_backoff = tokio::time::Instant::now() + Duration::from_secs(300);
            worker.idle_ota_earliest_at = Some(future_backoff);
            worker.handle_command(SyncCommand::SetIdle(true)).await;
            assert_eq!(
                worker.idle_ota_earliest_at,
                Some(future_backoff),
                "SetIdle(true) must not wipe a future idle OTA backoff deadline"
            );

            // A past deadline is cleared when entering idle.
            worker.idle_ota_earliest_at =
                Some(tokio::time::Instant::now() - Duration::from_secs(5));
            worker.handle_command(SyncCommand::SetIdle(true)).await;
            assert!(
                worker.idle_ota_earliest_at.is_none(),
                "SetIdle(true) should clear already-expired deadlines"
            );
        });
    }

    #[tokio::test]
    async fn refresh_all_clears_user_paused_when_gateway_snapshot_succeeds() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("dirs");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            // Serve minimal JSON responses for pull_live_snapshot (/api/v1/status, etc.)
            for _ in 0..8 {
                let Ok((mut sock, _)) =
                    tokio::time::timeout(Duration::from_secs(2), listener.accept())
                        .await
                        .unwrap_or(Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "timeout",
                        )))
                else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /api/v1/status ") {
                    r#"{"version":"0.0.8","uptime_secs":12,"inference_addr":"127.0.0.1:8787","admin_addr":"127.0.0.1:8788","safe_mode":false,"revision":1,"active_requests":0,"idle_secs":5}"#
                } else {
                    "{}"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });

        let mut worker = make_idle_worker(dirs);
        worker.user_paused = true;
        worker.admin = Some((
            crate::client::AdminClient::new(format!("http://{addr}"), "test-admin-key")
                .expect("admin client"),
            addr.to_string(),
        ));

        worker.handle_command(SyncCommand::RefreshAll).await;
        assert!(
            !worker.user_paused,
            "SyncCommand::RefreshAll must clear user_paused once a live gateway responds"
        );
        server.abort();
    }
}
