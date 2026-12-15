//! 桌面端后台软件更新（OTA）异步检查与静默预下载事件处理。

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_x::ota::{
    MAX_AUTO_APPLY_FAILURES, OtaError, PreparedUpdate, ReleaseOffer, UpdateState,
    auto_apply_backoff,
};

use super::WorkspaceRuntime;
use crate::session::Update;
use crate::session::views::{manual_ota_check_feedback, ota_snapshot};
use crate::updater::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, DesktopUpdater, IdleAutoUpdateCheck, OtaApplyLock,
    is_ota_apply_in_progress, should_auto_apply_when_idle,
};

pub(in crate::session) enum OtaBgEvent {
    Checked {
        manual: bool,
        result: Result<Option<ReleaseOffer>, OtaError>,
    },
    Staged {
        manual: bool,
        version: String,
        result: Result<PreparedUpdate, OtaError>,
    },
}

pub(super) fn spawn_background_ota_check(
    updater: &DesktopUpdater,
    dirs: &zenpie_x::dirs::Dirs,
    ota_bg_tx: &UnboundedSender<OtaBgEvent>,
    delay: Option<Duration>,
) {
    let (_, bg_cfg, bg_cache) = updater.background_check_params();
    let bg_dirs = dirs.clone();
    let bg_ota_tx = ota_bg_tx.clone();
    tokio::spawn(async move {
        if let Some(d) = delay {
            tokio::time::sleep(d).await;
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

pub(super) fn handle_ota_bg_event(
    rt: &mut WorkspaceRuntime,
    bg: OtaBgEvent,
    tx: &UnboundedSender<Update>,
) {
    let Some(u) = &mut rt.updater else {
        return;
    };
    match bg {
        OtaBgEvent::Checked { manual, result } => {
            if !manual && rt.manual_check_in_flight {
                return;
            }
            if manual {
                rt.manual_check_in_flight = false;
            }
            let _ = u.apply_check_result(result);
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            let auto_download_offer = if u.prefs().should_auto_download()
                && let UpdateState::Available(offer) = u.state().clone()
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
            match u.arm_staged(prepared) {
                Ok(prep) => {
                    let ready_ver = prep.version.clone();
                    rt.idle_ota_earliest_at = None;
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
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
                        rt.idle_ota_earliest_at = backoff_deadline_for_guard(&rt.idle_ota_guard);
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
                rt.idle_ota_earliest_at = backoff_deadline_for_guard(&rt.idle_ota_guard);
            }
            u.apply_stage_error(&e);
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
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
            tokio::spawn(async move {
                let result = zenpie_x::ota::download_and_stage(
                    &dl_client, &dl_cfg, &offer, &dl_data, &dl_target,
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
                rt.idle_ota_earliest_at = backoff_deadline_for_guard(&rt.idle_ota_guard);
            }
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            if manual {
                let _ = tx.send(Update::Error(format!("启动自动下载失败：{e}")));
            }
        }
    }
}

fn backoff_deadline_for_guard(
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

/// Pure deadline computation for event-driven idle auto-update: schedules a single one-shot
/// wake at the exact moment user/gateway idle grace or failure backoff expires (zero periodic
/// polling while idle or while requests are active).
pub(super) fn next_idle_ota_deadline(
    rt: &WorkspaceRuntime,
    has_active_inflight: bool,
) -> Option<tokio::time::Instant> {
    if DesktopUpdater::auto_disabled() || is_ota_apply_in_progress() {
        return None;
    }
    let u = rt.updater.as_ref()?;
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

/// 当本地网关连续空闲且桌面端无打开弹窗/近期操作时，自动下载或在就绪后静默触发重启更新。
///
/// 返回 `true` 表示已成功装弹并发送 [`Update::QuitApp`]，调用方应立刻跳出主循环。
pub(super) async fn maybe_auto_apply_when_idle(
    rt: &mut WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
) -> bool {
    if DesktopUpdater::auto_disabled() || is_ota_apply_in_progress() {
        return false;
    }
    let now = Instant::now();
    let Some(u) = rt.updater.as_ref() else {
        return false;
    };
    let prefs = u.prefs().clone();
    if !prefs.auto_check || !prefs.auto_apply_when_idle {
        return false;
    }
    let grace = Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS);
    match u.state().clone() {
        UpdateState::Available(offer) => {
            if !rt.idle_ota_guard.can_attempt(&offer.version, now) {
                rt.idle_ota_earliest_at = backoff_deadline_for_guard(&rt.idle_ota_guard);
                return false;
            }
            start_background_stage(rt, offer, false, tx);
            false
        }
        UpdateState::Ready(prep) => {
            if !rt.idle_ota_guard.can_attempt(&prep.version, now) {
                rt.idle_ota_earliest_at = backoff_deadline_for_guard(&rt.idle_ota_guard);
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
                let remaining = if active > 0 {
                    grace
                } else {
                    Duration::from_secs(
                        DEFAULT_IDLE_AUTO_UPDATE_SECS
                            .saturating_sub(idle_secs)
                            .max(1),
                    )
                };
                rt.idle_ota_earliest_at = Some(tokio::time::Instant::now() + remaining);
                return false;
            }
            let Some(apply_lock) = OtaApplyLock::try_acquire() else {
                return false;
            };
            // 停机前二次复核网关状态，关闭检查与停机之间的 TOCTOU 窗口。
            let Some((recheck_active, recheck_idle)) = query_local_gateway_idle(rt).await else {
                rt.idle_ota_earliest_at = Some(tokio::time::Instant::now() + grace);
                return false;
            };
            if rt.ui_busy.load(Ordering::Acquire)
                || recheck_active > 0
                || recheck_idle < DEFAULT_IDLE_AUTO_UPDATE_SECS
            {
                let remaining = if recheck_active > 0 || rt.ui_busy.load(Ordering::Acquire) {
                    grace
                } else {
                    Duration::from_secs(
                        DEFAULT_IDLE_AUTO_UPDATE_SECS
                            .saturating_sub(recheck_idle)
                            .max(1),
                    )
                };
                rt.idle_ota_earliest_at = Some(tokio::time::Instant::now() + remaining);
                return false;
            }
            let version = prep.version.clone();
            let ctl = rt.ctl.take();
            let apply_res = match rt.updater.as_mut() {
                Some(u) => u.restart_to_apply_with_mode(ctl, false).await,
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
                    rt.idle_ota_earliest_at = backoff_deadline_for_guard(&rt.idle_ota_guard);
                    tracing::warn!(version = %version, "空闲自动重启更新失败，已进入退避：{err}");
                    false
                }
            }
        }
        _ => false,
    }
}
