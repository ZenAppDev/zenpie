//! 桌面端后台软件更新（OTA）异步检查与静默预下载事件处理。

use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_x::ota::{OtaError, PreparedUpdate, ReleaseOffer, UpdateState};

use super::WorkspaceRuntime;
use crate::session::Update;
use crate::session::views::{manual_ota_check_feedback, ota_snapshot};
use crate::updater::DesktopUpdater;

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
            let auto_download_offer = if u.prefs().auto_download
                && let UpdateState::Available(offer) = u.state().clone()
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
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        if manual {
                            let _ = tx.send(Update::Error(format!("启动自动下载失败：{e}")));
                        }
                    }
                }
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
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    if is_manual {
                        let _ = tx.send(Update::Notice(format!(
                            "更新包 v{ready_ver} 已校验就绪，点击「立即重启更新」应用"
                        )));
                    }
                }
                Err(e) => {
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
