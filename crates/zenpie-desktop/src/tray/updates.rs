//! Tray OTA update check/download/verify/apply flow and safe local plugin updates.

use std::time::{Duration, Instant};

use zenpie_x::ota::UpdateState;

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
/// 托盘后台发现待应用更新后，轮询本地网关空闲状态的周期。
pub(super) const TRAY_IDLE_OTA_POLL_INTERVAL: Duration = Duration::from_secs(15);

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

    pub(super) fn should_poll_idle_ota(&self) -> bool {
        if !self.is_idle() || DesktopUpdater::auto_disabled() || is_ota_apply_in_progress() {
            return false;
        }
        if self.store.read(|s| s.update_phase.is_busy()) {
            return false;
        }
        let has_candidate = self.updater.as_ref().is_some_and(|u| {
            matches!(u.state(), UpdateState::Available(_) | UpdateState::Ready(_))
        }) || self.store.read(|s| s.summary.update_version.is_some());
        if !has_candidate {
            return false;
        }
        let prefs = UpdatePreferences::load_from_dirs(&self.dirs);
        prefs.auto_check && prefs.auto_apply_when_idle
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
        let prefs = UpdatePreferences::load_from_dirs(&self.dirs);
        if !prefs.auto_check {
            return;
        }
        let Some(mut u) = self.take_refreshed_updater() else {
            return;
        };
        let _ = u.set_prefs(prefs.clone());
        let _ = u.hydrate_from_shared_or_staged();
        if !matches!(
            u.state(),
            UpdateState::Available(_) | UpdateState::Ready(_) | UpdateState::Downloading { .. }
        ) {
            let _ = u.check_cached(false).await;
        }
        let state = u.state().clone();
        self.record_initial_update_state(u, state);
    }

    /// 托盘纯空闲态下检查网关是否已连续空闲 60 秒；满足条件时自动下载校验并静默以
    /// `--gui --minimized` 重启更新（绝不意外弹出主窗口）。
    pub(super) async fn handle_idle_auto_apply(&mut self) {
        if !self.should_poll_idle_ota() {
            return;
        }
        let prefs = UpdatePreferences::load_from_dirs(&self.dirs);
        if !prefs.auto_check || !prefs.auto_apply_when_idle {
            return;
        }
        let Some(mut u) = self.take_refreshed_updater() else {
            return;
        };
        let _ = u.set_prefs(prefs.clone());
        let _ = u.hydrate_from_shared_or_staged();

        let now = Instant::now();
        if let UpdateState::Available(offer) = u.state().clone() {
            if !self.idle_ota_guard.can_attempt(&offer.version, now) {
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
                    // 下载校验完成后立刻返回事件循环，优先消化期间可能到来的打开窗口 / SetIdle(false)
                    // 指令；待下一次空闲轮询确认仍处于纯空闲态后再执行静默重启生效。
                    self.updater = Some(u);
                    return;
                }
                Err(err) => {
                    self.idle_ota_guard
                        .record_failure(&ver, &err, Instant::now());
                    tracing::warn!(version = %ver, "托盘后台自动下载更新失败：{err}");
                    self.updater = Some(u);
                    return;
                }
            }
        }

        let UpdateState::Ready(prep) = u.state().clone() else {
            self.updater = Some(u);
            return;
        };
        let ver = prep.version.clone();
        if !self.idle_ota_guard.can_attempt(&ver, Instant::now()) {
            self.updater = Some(u);
            return;
        }

        let Some((active, idle_secs)) = self.query_tray_local_gateway_idle().await else {
            self.updater = Some(u);
            return;
        };
        let check = IdleAutoUpdateCheck {
            auto_disabled: DesktopUpdater::auto_disabled(),
            auto_check: prefs.auto_check,
            auto_apply_when_idle: prefs.auto_apply_when_idle,
            apply_in_progress: is_ota_apply_in_progress(),
            gateway_active_requests: active,
            gateway_idle_secs: idle_secs,
            grace_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
            ui_busy: !self.is_idle(),
        };
        if !should_auto_apply_when_idle(check) {
            self.updater = Some(u);
            return;
        }

        let Some(apply_lock) = OtaApplyLock::try_acquire() else {
            self.updater = Some(u);
            return;
        };
        // 二次复核网关空闲态，关闭竞态窗口。
        let Some((recheck_active, recheck_idle)) = self.query_tray_local_gateway_idle().await
        else {
            self.updater = Some(u);
            return;
        };
        if !self.is_idle() || recheck_active > 0 || recheck_idle < DEFAULT_IDLE_AUTO_UPDATE_SECS {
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
                tracing::warn!(version = %ver, "托盘空闲自动重启更新失败，已进入退避：{err}");
                self.updater = Some(u);
            }
        }
    }

    pub(super) async fn handle_check_updates(&mut self) {
        self.idle_ota_guard.reset();
        if self.store.read(|s| s.update_phase.is_busy()) {
            return;
        }
        self.mark_checking_updates();
        let Some(mut u) = self.take_refreshed_updater() else {
            self.report_updater_disabled();
            (self.on_changed)();
            return;
        };
        match u.check_cached(true).await.clone() {
            UpdateState::Available(offer) => {
                let ver = offer.version;
                self.store.update(|s| {
                    s.checking_updates = false;
                    s.update_phase = TrayUpdatePhase::Idle;
                    s.summary.update_version = Some(ver.clone());
                    s.status_notice = Some(format!("发现新版本 v{ver}，点击即可直接更新"));
                });
                self.updater = Some(u);
            }
            UpdateState::UpToDate => {
                self.finish_up_to_date_check().await;
            }
            UpdateState::Ready(prep) => {
                let ver = prep.version;
                self.store.update(|s| {
                    s.checking_updates = false;
                    s.update_phase = TrayUpdatePhase::Ready {
                        version: ver.clone(),
                    };
                    s.summary.update_version = Some(ver.clone());
                    s.status_notice = Some(format!("v{ver} 已就绪，点击立即重启更新"));
                });
                self.updater = Some(u);
            }
            UpdateState::Failed(msg) => {
                self.report_update_check_failed(msg);
                self.updater = Some(u);
            }
            _ => {
                self.store.update(|s| {
                    s.checking_updates = false;
                    s.update_phase = TrayUpdatePhase::Idle;
                });
                self.updater = Some(u);
            }
        }
        if self.is_idle() {
            collect_allocator_memory();
        }
        (self.on_changed)();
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
