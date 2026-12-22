use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_x::ota::{
    MAX_AUTO_APPLY_FAILURES, OtaError, OtaLock, OtaLockKind, OtaMachine, PreparedUpdate,
    ReleaseOffer, UpdatePreferences, UpdateState,
};

use super::WorkspaceRuntime;
use crate::session::Update;
use crate::session::views::{manual_ota_check_feedback, ota_snapshot};
use crate::updater::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, DesktopUpdater, IdleAutoUpdateCheck, OtaApplyLock,
    auto_update_backoff_deadline, is_ota_apply_in_progress, notify_peer_ota_changed_async,
    register_gui_ui_busy, register_ota_changed_notifier, should_auto_apply_when_idle,
};

pub enum OtaBgEvent {
    Checked {
        manual: bool,
        result: Result<Option<ReleaseOffer>, OtaError>,
    },
    Progress {
        version: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    Staged {
        manual: bool,
        version: String,
        result: Result<PreparedUpdate, OtaError>,
    },
    StatusChanged,
}

fn ensure_gui_ota_hooks(rt: &WorkspaceRuntime) {
    register_gui_ui_busy(Arc::clone(&rt.ui_busy));
    let bg_tx = rt.ota_bg_tx.clone();
    register_ota_changed_notifier(Arc::new(move || {
        let _ = bg_tx.send(OtaBgEvent::StatusChanged);
    }));
}

pub fn spawn_background_ota_check(
    updater: &DesktopUpdater,
    dirs: &zenpie_x::dirs::Dirs,
    ota_bg_tx: &UnboundedSender<OtaBgEvent>,
    delay: Option<Duration>,
) {
    let update_dir = dirs.data.join("update");
    if OtaLock::is_locked(&update_dir, OtaLockKind::Owner) {
        let _ = ota_bg_tx.send(OtaBgEvent::StatusChanged);
        return;
    }
    let (_, bg_cfg, bg_cache) = updater.background_check_params();
    let bg_dirs = dirs.clone();
    let bg_ota_tx = ota_bg_tx.clone();
    tokio::spawn(async move {
        if let Some(d) = delay {
            tokio::time::sleep(d).await;
        }
        if OtaLock::is_locked(&bg_dirs.data.join("update"), OtaLockKind::Owner) {
            let _ = bg_ota_tx.send(OtaBgEvent::StatusChanged);
            return;
        }
        let net_cfg = zenpie_x::proxy::load_network_config(&bg_dirs).unwrap_or_default();
        let result = match zenpie_x::ota::http_client_with_network_config(&[], &net_cfg) {
            Ok(bg_client) => {
                zenpie_x::ota::check_latest_cached(&bg_client, &bg_cfg, &bg_cache, false).await
            }
            Err(e) => Err(e),
        };
        let _ = bg_ota_tx.send(OtaBgEvent::Checked {
            manual: false,
            result,
        });
    });
}

pub fn handle_ota_bg_event(
    rt: &mut WorkspaceRuntime,
    bg: OtaBgEvent,
    tx: &UnboundedSender<Update>,
) {
    ensure_gui_ota_hooks(rt);
    let Some(u) = &mut rt.updater else {
        return;
    };
    match bg {
        OtaBgEvent::StatusChanged => {
            let disk_prefs = UpdatePreferences::load_from_dirs(&rt.dirs);
            if u.prefs() != &disk_prefs {
                u.adopt_prefs(disk_prefs);
            }
            let _ = u.sync_from_disk();
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
        }
        OtaBgEvent::Progress {
            version,
            downloaded_bytes,
            total_bytes,
        } => {
            u.apply_download_progress(version, downloaded_bytes, total_bytes);
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
        }
        OtaBgEvent::Checked { manual, result } => {
            if !manual && rt.manual_check_in_flight {
                return;
            }
            if manual {
                rt.manual_check_in_flight = false;
            }
            let _ = u.apply_check_result_with_manual(result, manual);
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            notify_peer_ota_changed_async(rt.dirs.runtime.clone(), "zenpie-tray");
            let auto_download_offer = if u.prefs().should_auto_download()
                && let UpdateState::Available(offer) = u.state().clone()
                && !u.should_skip_auto_download(&offer, manual)
                && (manual
                    || rt
                        .idle_ota_guard
                        .can_attempt(&offer.version, Instant::now()))
            {
                Some(offer)
            } else {
                None
            };
            if manual
                && let Some(feedback) =
                    manual_ota_check_feedback(u.state(), auto_download_offer.is_some())
            {
                let _ = tx.send(feedback);
            }
            if let Some(offer) = auto_download_offer {
                start_background_stage(rt, offer, manual, tx);
            }
        }
        OtaBgEvent::Staged {
            manual,
            version,
            result: Ok(prepared),
        } => {
            let is_manual = manual || std::mem::take(&mut rt.pending_manual_download);
            match u.mark_staged(prepared) {
                Ok(prep) => {
                    let ready_ver = prep.version.clone();
                    rt.idle_ota_earliest_at = None;
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    notify_peer_ota_changed_async(rt.dirs.runtime.clone(), "zenpie-tray");
                    if is_manual {
                        let _ = tx.send(Update::Notice(format!(
                            "更新包 v{ready_ver} 已校验就绪，点击「立即重启更新」应用"
                        )));
                    }
                }
                Err(e) => {
                    if !is_manual {
                        rt.idle_ota_guard
                            .record_failure(&version, &e, Instant::now());
                        rt.idle_ota_earliest_at = auto_update_backoff_deadline(&rt.idle_ota_guard);
                    }
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    if is_manual {
                        let _ = tx.send(Update::Error(format!("准备更新包 v{version} 失败：{e}")));
                    }
                }
            }
        }
        OtaBgEvent::Staged {
            manual,
            version,
            result: Err(e),
        } => {
            let is_manual = manual || std::mem::take(&mut rt.pending_manual_download);
            if !is_manual {
                rt.idle_ota_guard
                    .record_failure(&version, &e, Instant::now());
                rt.idle_ota_earliest_at = auto_update_backoff_deadline(&rt.idle_ota_guard);
            }
            u.apply_stage_error(&e);
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            notify_peer_ota_changed_async(rt.dirs.runtime.clone(), "zenpie-tray");
            if is_manual {
                let _ = tx.send(Update::Error(format!(
                    "下载或校验更新包 v{version} 失败：{e}"
                )));
            }
        }
    }
}

fn start_background_stage(
    rt: &mut WorkspaceRuntime,
    offer: ReleaseOffer,
    manual: bool,
    tx: &UnboundedSender<Update>,
) {
    let Some(u) = &mut rt.updater else {
        return;
    };
    let version = offer.version.clone();
    match u.begin_background_download(version.clone()) {
        Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            let bg_ota_tx = rt.ota_bg_tx.clone();
            let prog_tx = rt.ota_bg_tx.clone();
            let prog_ver = version.clone();
            let last_sent = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            tokio::spawn(async move {
                let result = zenpie_x::ota::download_and_stage_with_progress(
                    &dl_client,
                    &dl_cfg,
                    &offer,
                    &dl_data,
                    &dl_target,
                    move |downloaded_bytes, total_bytes| {
                        let should_emit = last_sent
                            .lock()
                            .map(|mut ts| {
                                if ts.elapsed() >= Duration::from_millis(250)
                                    || total_bytes.is_some_and(|t| downloaded_bytes >= t)
                                {
                                    *ts = Instant::now();
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if should_emit {
                            let _ = prog_tx.send(OtaBgEvent::Progress {
                                version: prog_ver.clone(),
                                downloaded_bytes,
                                total_bytes,
                            });
                        }
                    },
                )
                .await;
                let _ = bg_ota_tx.send(OtaBgEvent::Staged {
                    manual,
                    version,
                    result,
                });
            });
        }
        Err(e) => {
            if !manual {
                rt.idle_ota_guard
                    .record_failure(&version, &e, Instant::now());
                rt.idle_ota_earliest_at = auto_update_backoff_deadline(&rt.idle_ota_guard);
            }
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            if manual {
                let _ = tx.send(Update::Error(format!("启动自动下载失败：{e}")));
            }
        }
    }
}

pub fn next_idle_ota_deadline(
    rt: &WorkspaceRuntime,
    has_active_inflight: bool,
) -> Option<tokio::time::Instant> {
    ensure_gui_ota_hooks(rt);
    if DesktopUpdater::auto_disabled() || is_ota_apply_in_progress() {
        return None;
    }
    if OtaLock::is_locked(&rt.dirs.data.join("update"), OtaLockKind::Owner) {
        return None;
    }
    let u = rt.updater.as_ref()?;
    if u.external_manager().is_some() {
        return None;
    }
    let prefs = u.prefs();
    if !prefs.auto_check || !prefs.auto_apply_when_idle {
        return None;
    }
    if rt.idle_ota_guard.is_paused_non_retryable()
        || rt.idle_ota_guard.consecutive_failures() >= MAX_AUTO_APPLY_FAILURES
    {
        return None;
    }
    match u.state() {
        UpdateState::Available(offer) => {
            if rt
                .idle_ota_guard
                .can_attempt(&offer.version, Instant::now())
            {
                Some(
                    rt.idle_ota_earliest_at
                        .unwrap_or_else(tokio::time::Instant::now),
                )
            } else {
                rt.idle_ota_earliest_at
            }
        }
        UpdateState::Ready(prep) => {
            if has_active_inflight {
                return None;
            }
            let grace = Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS);
            let user_idle_at = rt.last_user_cmd_at + grace;
            if rt.idle_ota_guard.can_attempt(&prep.version, Instant::now()) {
                Some(match rt.idle_ota_earliest_at {
                    Some(earliest) => earliest.max(user_idle_at),
                    None => user_idle_at,
                })
            } else {
                rt.idle_ota_earliest_at
                    .map(|earliest| earliest.max(user_idle_at))
            }
        }
        _ => None,
    }
}

async fn query_local_gateway_idle(rt: &WorkspaceRuntime) -> Option<(u64, u64)> {
    if rt.local_daemon_stopped {
        return Some((0, DEFAULT_IDLE_AUTO_UPDATE_SECS));
    }
    let st = tokio::time::timeout(Duration::from_secs(3), rt.local_admin.status())
        .await
        .ok()?
        .ok()?;
    Some((st.active_requests, st.idle_secs))
}

pub async fn maybe_auto_apply_when_idle(
    rt: &mut WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
) -> bool {
    ensure_gui_ota_hooks(rt);
    if DesktopUpdater::auto_disabled() || is_ota_apply_in_progress() {
        return false;
    }
    let update_dir = rt.dirs.data.join("update");
    let Some(_owner_lock) = OtaLock::try_acquire(&update_dir, OtaLockKind::Owner) else {
        return false;
    };
    let now = Instant::now();
    let Some(u) = rt.updater.as_ref() else {
        return false;
    };
    if u.external_manager().is_some() {
        return false;
    }
    let prefs = u.prefs().clone();
    if !prefs.auto_check || !prefs.auto_apply_when_idle {
        return false;
    }
    let grace = Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS);
    match u.state().clone() {
        UpdateState::Available(offer) => {
            if !rt.idle_ota_guard.can_attempt(&offer.version, now) {
                rt.idle_ota_earliest_at = auto_update_backoff_deadline(&rt.idle_ota_guard);
                return false;
            }
            start_background_stage(rt, offer, false, tx);
            false
        }
        UpdateState::Ready(prep) => {
            if !rt.idle_ota_guard.can_attempt(&prep.version, now) {
                rt.idle_ota_earliest_at = auto_update_backoff_deadline(&rt.idle_ota_guard);
                return false;
            }
            let recent_ui_cmd = rt.last_user_cmd_at.elapsed() < grace;
            let ui_busy = rt.ui_busy.load(Ordering::Acquire)
                || recent_ui_cmd
                || rt.manual_check_in_flight
                || rt.plugin_batch_update_in_flight.load(Ordering::Acquire);
            if ui_busy {
                if !recent_ui_cmd {
                    rt.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
                }
                return false;
            }
            let Some((active, idle_secs)) = query_local_gateway_idle(rt).await else {
                rt.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
                return false;
            };
            let check = IdleAutoUpdateCheck {
                auto_disabled: DesktopUpdater::auto_disabled(),
                auto_check: prefs.auto_check,
                auto_apply_when_idle: prefs.auto_apply_when_idle,
                apply_in_progress: is_ota_apply_in_progress(),
                gateway_active_requests: active,
                gateway_idle_secs: idle_secs,
                grace_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
                ui_busy,
            };
            if !should_auto_apply_when_idle(check) {
                let wait = OtaMachine::next_idle_wait_secs(
                    active,
                    idle_secs,
                    DEFAULT_IDLE_AUTO_UPDATE_SECS,
                )
                .max(1);
                rt.idle_ota_earliest_at =
                    Some(tokio::time::Instant::now() + Duration::from_secs(wait));
                return false;
            }
            let Some(apply_lock) = OtaApplyLock::try_acquire(&update_dir) else {
                return false;
            };

            let Some((recheck_active, recheck_idle)) = query_local_gateway_idle(rt).await else {
                rt.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
                return false;
            };
            if rt.ui_busy.load(Ordering::Acquire)
                || recheck_active > 0
                || recheck_idle < DEFAULT_IDLE_AUTO_UPDATE_SECS
            {
                let wait = if rt.ui_busy.load(Ordering::Acquire) {
                    DEFAULT_IDLE_AUTO_UPDATE_SECS
                } else {
                    OtaMachine::next_idle_wait_secs(
                        recheck_active,
                        recheck_idle,
                        DEFAULT_IDLE_AUTO_UPDATE_SECS,
                    )
                    .max(1)
                };
                rt.idle_ota_earliest_at =
                    Some(tokio::time::Instant::now() + Duration::from_secs(wait));
                return false;
            }
            let version = prep.version.clone();
            let ctl = rt.ctl.take();
            let apply_res = match rt.updater.as_mut() {
                Some(u) => u.restart_to_apply(ctl).await,
                None => return false,
            };
            match apply_res {
                Ok(armed) => {
                    armed.keep_until_exit();
                    apply_lock.keep_until_exit();
                    rt.restarting_for_update = true;
                    tracing::info!(
                        version = %version,
                        idle_secs = recheck_idle,
                        "本地网关连续空闲，自动触发重启更新"
                    );
                    let _ = tx.send(Update::Notice(format!(
                        "网关已空闲，正在自动重启并更新至 v{version}…"
                    )));
                    let _ = tx.send(Update::QuitApp);
                    true
                }
                Err(err) => {
                    rt.idle_ota_guard
                        .record_failure(&version, &err, Instant::now());
                    rt.idle_ota_earliest_at = auto_update_backoff_deadline(&rt.idle_ota_guard);
                    tracing::warn!(version = %version, "空闲自动重启更新失败，已进入退避：{err}");
                    false
                }
            }
        }
        _ => false,
    }
}
