use std::path::Path;
use std::time::{Duration, Instant};

use zenpie_x::ota::{MAX_AUTO_APPLY_FAILURES, OtaLock, OtaLockKind, OtaMachine, UpdateState};

use crate::plugins::PluginCenter;
use crate::tray_memory::collect_allocator_memory;
use crate::updater::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, DesktopUpdater, IdleAutoUpdateCheck, OtaApplyLock,
    UpdatePreferences, auto_update_backoff_deadline, is_ota_apply_in_progress,
    notify_peer_ota_changed_async, should_auto_apply_when_idle,
};

use super::snapshot::{open_local_host_refreshed, probe_local_admin};
use super::worker::SyncWorker;
use super::{TrayUpdatePhase, format_tray_plugin_update_notice};

pub(super) const TRAY_PERIODIC_OTA_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

async fn query_gui_ipc_status(runtime_dir: &Path) -> Option<bool> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime_dir, "zenpie-gui");
    if let Ok(raw) =
        zenpie_x::ipc::call_with_timeout(&ep, br#"{"cmd":"status"}"#, Duration::from_millis(500))
            .await
    {
        if let Ok(mut val) = zenpie_x::json::from_slice::<serde_json::Value>(&raw)
            && let Some(Ok(ok)) = zenpie_x::ipc::take_envelope_response(&mut val)
        {
            let busy = ok
                .get("ui_busy")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            return Some(busy);
        }
        return Some(false);
    }
    if zenpie_x::ipc::call_with_timeout(&ep, br#"{"cmd":"ping"}"#, Duration::from_millis(300))
        .await
        .is_ok()
    {
        return Some(false);
    }
    None
}

impl SyncWorker {
    pub(super) fn ensure_ota_owner_lock(&mut self) -> bool {
        if self.ota_owner_lock.is_some() {
            return true;
        }
        self.ota_owner_lock =
            OtaLock::try_acquire(&self.dirs.data.join("update"), OtaLockKind::Owner);
        self.ota_owner_lock.is_some()
    }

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
                self.store.update(|s| {
                    s.summary.update_version = Some(ver);
                    if !s.update_phase.is_busy() {
                        s.update_phase = TrayUpdatePhase::Idle;
                    }
                });
                self.updater = Some(u);
                (self.on_changed)();
            }
            UpdateState::Downloading { version } => {
                self.store.update(|s| {
                    s.summary.update_version = Some(version.clone());
                    s.update_phase = TrayUpdatePhase::Downloading { version };
                });
                self.updater = Some(u);
                (self.on_changed)();
            }
            UpdateState::UpToDate | UpdateState::Idle => {
                self.store.update(|s| {
                    s.summary.update_version = None;
                    if !s.update_phase.is_busy() {
                        s.update_phase = TrayUpdatePhase::Idle;
                    }
                });
                self.updater = Some(u);
                (self.on_changed)();
            }
            _ => {
                self.updater = Some(u);
            }
        }
    }

    pub(super) fn handle_ota_changed(&mut self) {
        let prefs = self.refresh_cached_update_prefs();
        if let Some(mut u) = self.take_refreshed_updater() {
            if u.prefs() != &prefs {
                u.adopt_prefs(prefs);
            }
            let _ = u.sync_from_disk();
            let state = u.state().clone();
            self.record_initial_update_state(u, state);
        }
        self.idle_ota_guard.reset();
        self.idle_ota_earliest_at = None;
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
            Some(u) => {
                u.external_manager().is_none()
                    && matches!(u.state(), UpdateState::Available(_) | UpdateState::Ready(_))
            }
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

    pub(super) async fn handle_periodic_ota_check(&mut self) {
        if !self.is_idle() || DesktopUpdater::auto_disabled() || is_ota_apply_in_progress() {
            return;
        }
        if self.store.read(|s| s.update_phase.is_busy()) {
            return;
        }
        if !self.ensure_ota_owner_lock() {
            return;
        }
        let prefs = self.refresh_cached_update_prefs();
        if !prefs.auto_check {
            return;
        }
        let Some(mut u) = self.take_refreshed_updater() else {
            return;
        };
        if u.external_manager().is_some() {
            self.updater = Some(u);
            return;
        }
        if u.prefs() != &prefs {
            u.adopt_prefs(prefs);
        }
        let _ = u.sync_from_disk();
        if !matches!(
            u.state(),
            UpdateState::Available(_) | UpdateState::Ready(_) | UpdateState::Downloading { .. }
        ) {
            let _ = u.check_cached(false).await;
        }
        let state = u.state().clone();
        self.record_initial_update_state(u, state);
        notify_peer_ota_changed_async(self.dirs.runtime.clone(), "zenpie-gui");
        if self.idle_ota_guard.consecutive_failures() == 0 {
            self.idle_ota_earliest_at = None;
        }
    }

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
        if !self.ensure_ota_owner_lock() {
            return;
        }
        let grace = Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS);
        let Some(mut u) = self.take_refreshed_updater() else {
            self.idle_ota_earliest_at =
                Some(tokio::time::Instant::now() + TRAY_PERIODIC_OTA_CHECK_INTERVAL);
            return;
        };
        if u.external_manager().is_some() {
            self.updater = Some(u);
            return;
        }
        if u.prefs() != &prefs {
            u.adopt_prefs(prefs.clone());
        }
        let _ = u.sync_from_disk();
        if !u.is_ready() {
            let _ = u.hydrate_staged_from_disk();
        }

        let now = Instant::now();
        if let UpdateState::Available(offer) = u.state().clone() {
            if !self.idle_ota_guard.can_attempt(&offer.version, now) {
                self.idle_ota_earliest_at = auto_update_backoff_deadline(&self.idle_ota_guard);
                self.updater = Some(u);
                return;
            }
            let ver = offer.version.clone();
            match u.download_and_stage(offer, false).await {
                Ok(prep) => {
                    let ready_ver = prep.version.clone();
                    self.store.update(|s| {
                        s.summary.update_version = Some(ready_ver.clone());
                        s.update_phase = TrayUpdatePhase::Ready { version: ready_ver };
                    });
                    (self.on_changed)();
                    notify_peer_ota_changed_async(self.dirs.runtime.clone(), "zenpie-gui");
                    self.idle_ota_earliest_at = Some(tokio::time::Instant::now());
                    self.updater = Some(u);
                    return;
                }
                Err(err) => {
                    self.idle_ota_guard
                        .record_failure(&ver, &err, Instant::now());
                    self.idle_ota_earliest_at = auto_update_backoff_deadline(&self.idle_ota_guard);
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
            self.idle_ota_earliest_at = auto_update_backoff_deadline(&self.idle_ota_guard);
            self.updater = Some(u);
            return;
        }

        let gui_status = query_gui_ipc_status(&self.dirs.runtime).await;
        if gui_status == Some(true) {
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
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
            ui_busy: !self.is_idle() || gui_status == Some(true),
        };
        if !should_auto_apply_when_idle(check) {
            let wait =
                OtaMachine::next_idle_wait_secs(active, idle_secs, DEFAULT_IDLE_AUTO_UPDATE_SECS)
                    .max(1);
            self.idle_ota_earliest_at =
                Some(tokio::time::Instant::now() + Duration::from_secs(wait));
            self.updater = Some(u);
            return;
        }

        let Some(apply_lock) = OtaApplyLock::try_acquire(&self.dirs.data.join("update")) else {
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
            self.updater = Some(u);
            return;
        };
        let recheck_gui = query_gui_ipc_status(&self.dirs.runtime).await;
        let Some((recheck_active, recheck_idle)) = self.query_tray_local_gateway_idle().await
        else {
            self.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
            self.updater = Some(u);
            return;
        };
        if !self.is_idle()
            || recheck_gui == Some(true)
            || recheck_active > 0
            || recheck_idle < DEFAULT_IDLE_AUTO_UPDATE_SECS
        {
            let wait = if !self.is_idle() || recheck_gui == Some(true) {
                DEFAULT_IDLE_AUTO_UPDATE_SECS
            } else {
                OtaMachine::next_idle_wait_secs(
                    recheck_active,
                    recheck_idle,
                    DEFAULT_IDLE_AUTO_UPDATE_SECS,
                )
                .max(1)
            };
            self.idle_ota_earliest_at =
                Some(tokio::time::Instant::now() + Duration::from_secs(wait));
            self.updater = Some(u);
            return;
        }

        let gui_was_open = recheck_gui.is_some();
        self.stream = None;
        self.admin = None;
        let apply_res = if gui_was_open {
            u.restart_to_apply(None).await
        } else {
            u.restart_to_tray_apply(None).await
        };
        match apply_res {
            Ok(armed) => {
                self.ota_owner_lock = None;
                armed.keep_until_exit();
                apply_lock.keep_until_exit();
                tracing::info!(
                    version = %ver,
                    idle_secs = recheck_idle,
                    gui_was_open,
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
                self.idle_ota_earliest_at = auto_update_backoff_deadline(&self.idle_ota_guard);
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
        if let Some(mgr) = u.external_manager() {
            let msg = format!(
                "当前安装由 {} 管理，请运行 `{}` 更新",
                mgr.display_name(),
                mgr.upgrade_command()
            );
            self.report_update_check_failed(msg);
            self.updater = Some(u);
            (self.on_changed)();
            return;
        }
        let _ = u.sync_from_disk();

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
                    notify_peer_ota_changed_async(self.dirs.runtime.clone(), "zenpie-gui");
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
            let store_cb = self.store.clone();
            let on_changed_cb = std::sync::Arc::clone(&self.on_changed);
            let ver_cb = ver.clone();
            let last_ui = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            match u
                .download_and_stage_with_progress(offer, true, move |done, total| {
                    let should = last_ui
                        .lock()
                        .map(|mut ts| {
                            if ts.elapsed() >= Duration::from_millis(250)
                                || total.is_some_and(|t| done >= t)
                            {
                                *ts = Instant::now();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if should {
                        let notice = match total.filter(|&t| t > 0) {
                            Some(t) => {
                                let pct = done.saturating_mul(100) / t;
                                format!("正在下载并校验 v{ver_cb} ({pct}%)…")
                            }
                            None => format!("正在下载并校验 v{ver_cb}…"),
                        };
                        store_cb.update(|s| {
                            s.status_notice = Some(notice);
                        });
                        (on_changed_cb)();
                    }
                })
                .await
            {
                Ok(prep) => {
                    ready_version = Some(prep.version.clone());
                    notify_peer_ota_changed_async(self.dirs.runtime.clone(), "zenpie-gui");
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

        if let Some(ver) = ready_version {
            let Some(apply_lock) = OtaApplyLock::try_acquire(&self.dirs.data.join("update")) else {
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
            let gui_was_open = query_gui_ipc_status(&self.dirs.runtime).await.is_some();
            self.stream = None;
            self.admin = None;
            let apply_res = if gui_was_open {
                u.restart_to_apply(None).await
            } else {
                u.restart_to_tray_apply(None).await
            };
            match apply_res {
                Ok(armed) => {
                    self.ota_owner_lock = None;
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

            let mut up_to_date =
                DesktopUpdater::new_with_dirs(cfg, dirs.clone(), exe).expect("updater");
            up_to_date.apply_check_result(Ok(None));
            worker.updater = Some(up_to_date);
            assert!(
                worker.next_idle_ota_deadline_with(false).is_none(),
                "UpToDate updater must not trigger idle auto-apply"
            );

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

            let future_backoff = tokio::time::Instant::now() + Duration::from_secs(300);
            worker.idle_ota_earliest_at = Some(future_backoff);
            worker.handle_command(SyncCommand::SetIdle(true)).await;
            assert_eq!(
                worker.idle_ota_earliest_at,
                Some(future_backoff),
                "SetIdle(true) must not wipe a future idle OTA backoff deadline"
            );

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
