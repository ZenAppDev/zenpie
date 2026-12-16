//! Local daemon startup retry backoff loop and graceful shutdown command drain:
//! remains responsive to offline log inspection, log clearing, autostart toggling,
//! tray hide, and immediate retry commands while the local gateway is booting, and
//! flushes queued exit commands (`SaveDesktopPrefs`, `CloseForTray`) when closing.

use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::autostart;
use crate::session::commands_sync::format_clear_logs_notice;
use crate::session::views::{list_local_only_log_files, open_directory_in_explorer};
use crate::session::{Command, InstanceConnectionState, Update};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::session) enum StartupBackoffOutcome {
    RetryNow,
    Exit,
}

pub(in crate::session) fn startup_retry_delay_secs(attempt: u32) -> u64 {
    u64::from(attempt.clamp(1, 3))
}

pub(in crate::session) async fn wait_startup_retry_backoff(
    delay: Duration,
    commands: &mut UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
    autostart_cfg: &zenpie_x::autostart::AutostartConfig,
    logs_dir: Option<&Path>,
) -> StartupBackoffOutcome {
    wait_startup_retry_backoff_with_opener(
        delay,
        commands,
        tx,
        autostart_cfg,
        logs_dir,
        open_directory_in_explorer,
    )
    .await
}

pub(in crate::session) async fn wait_startup_retry_backoff_with_opener(
    delay: Duration,
    commands: &mut UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
    autostart_cfg: &zenpie_x::autostart::AutostartConfig,
    logs_dir: Option<&Path>,
    open_dir_fn: impl Fn(&Path) -> Result<(), String>,
) -> StartupBackoffOutcome {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);

    loop {
        tokio::select! {
            _ = tx.closed() => return StartupBackoffOutcome::Exit,
            _ = &mut sleep => return StartupBackoffOutcome::RetryNow,
            cmd = commands.recv() => match cmd {
                None | Some(Command::CloseForTray) => return StartupBackoffOutcome::Exit,
                Some(Command::RestartDaemon) => {
                    let _ = tx.send(Update::Notice("正在重试启动本地服务…".into()));
                    let _ = tx.send(Update::LocalServiceState {
                        state: InstanceConnectionState::Connecting,
                        version: None,
                    });
                    return StartupBackoffOutcome::RetryNow;
                }
                Some(Command::SetAutostart(enabled)) => {
                    let res = if enabled {
                        autostart::enable(autostart_cfg).map(|_| ())
                    } else {
                        autostart::disable(autostart_cfg)
                    };
                    match res {
                        Ok(()) => {
                            let _ = tx.send(Update::Autostart(enabled));
                        }
                        Err(err) => {
                            let _ = tx.send(Update::Error(err.to_string()));
                        }
                    }
                }
                Some(Command::OpenLogsDir) => match logs_dir {
                    Some(dir) => match open_dir_fn(dir) {
                        Ok(()) => {
                            let _ = tx.send(Update::Notice(format!(
                                "已打开日志目录：{}",
                                dir.display()
                            )));
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e));
                        }
                    },
                    None => {
                        let _ = tx.send(Update::Error("无法定位本地日志目录".into()));
                    }
                },
                Some(Command::LoadLogFiles) => {
                    if let Some(dir) = logs_dir {
                        let d = dir.to_path_buf();
                        let files = tokio::task::spawn_blocking(move || list_local_only_log_files(&d))
                            .await
                            .unwrap_or_default();
                        let _ = tx.send(Update::LogFiles(files));
                    }
                }
                Some(Command::LoadLogTail { file, lines }) => {
                    if let Some(dir) = logs_dir {
                        let _ = tx.send(Update::LogTailLoading(true));
                        let d = dir.to_path_buf();
                        let fname = file.clone();
                        let max_lines = if lines == 0 { 200 } else { lines.min(5000) };
                        let res = tokio::task::spawn_blocking(move || {
                            zenpie_x::logging::read_log_tail(&d, Path::new(&fname), max_lines)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                        match res {
                            Ok(content) => {
                                let _ = tx.send(Update::LogTail { file, content });
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!(
                                    "读取日志文件「{file}」失败：{e}"
                                )));
                            }
                        }
                        let _ = tx.send(Update::LogTailLoading(false));
                    } else {
                        let _ = tx.send(Update::LogTailLoading(false));
                        let _ = tx.send(Update::Error("无法定位本地日志目录".into()));
                    }
                }
                Some(Command::ClearLogs) => {
                    if let Some(dir) = logs_dir {
                        let d = dir.to_path_buf();
                        let res = tokio::task::spawn_blocking(move || {
                            let cleared = zenpie_x::logging::clear_log_files(&d)?;
                            let files = list_local_only_log_files(&d);
                            Ok::<_, std::io::Error>((cleared, files))
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                        match res {
                            Ok((cleared, files)) => {
                                let _ = tx.send(Update::Logs(Vec::new()));
                                let _ = tx.send(Update::LogTail {
                                    file: String::new(),
                                    content: String::new(),
                                });
                                let _ = tx.send(Update::LogFiles(files));
                                let _ = tx.send(Update::Notice(format_clear_logs_notice(
                                    cleared.freed_bytes,
                                    cleared.removed_files,
                                    cleared.truncated_files,
                                )));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!("清理日志失败：{e}")));
                            }
                        }
                    } else {
                        let _ = tx.send(Update::Error("无法定位本地日志目录".into()));
                    }
                }
                Some(Command::RefreshProviderQuotas | Command::EnsureProviderQuotasFresh) => {
                    let _ = tx.send(Update::ProviderQuotasLoading(false));
                }
                Some(Command::ApplySafePluginUpdates) => {
                    let _ = tx.send(Update::SafePluginUpdatesRunning(false));
                    let _ = tx.send(Update::Error("本地服务暂未就绪，请稍后重试".into()));
                }
                Some(Command::PreviewUpdate { id, .. }) => {
                    let _ = tx.send(Update::PluginUpdating {
                        plugin_id: id,
                        updating: false,
                    });
                    let _ = tx.send(Update::Error("本地服务暂未就绪，请稍后重试".into()));
                }
                Some(Command::ConfirmApply { dialog, .. }) => {
                    if dialog.from_version.is_some() {
                        let _ = tx.send(Update::PluginUpdating {
                            plugin_id: dialog.plugin_id,
                            updating: false,
                        });
                    }
                    let _ = tx.send(Update::Error("本地服务暂未就绪，请稍后重试".into()));
                }
                Some(_) => {}
            }
        }
    }
}

/// Drain trailing exit commands (`SaveDesktopPrefs`, `CloseForTray`) that may already be queued
/// when `tx.closed()` wins the final `tokio::select!` during hide-to-tray or UI-only exit.
pub(super) fn drain_pending_shutdown_commands(
    config_dir: &Path,
    closing_for_tray: &mut bool,
    updater: &mut Option<crate::updater::DesktopUpdater>,
    commands: &mut UnboundedReceiver<Command>,
) {
    while let Ok(cmd) = commands.try_recv() {
        match cmd {
            Command::SaveDesktopPrefs(prefs) => {
                let _ = prefs.save(config_dir);
            }
            Command::CloseForTray => {
                *closing_for_tray = true;
                if let Some(u) = updater.as_mut() {
                    u.cancel_armed_background();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::DesktopPrefs;
    use crate::updater::DesktopUpdater;

    #[test]
    fn drain_pending_shutdown_commands_persists_prefs_and_cancels_armed_helper() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = zenpie_x::dirs::Dirs::under(dir.path());
        dirs.ensure().expect("dirs");
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let exe = bin_dir.join("zenpie.exe");
        std::fs::copy(std::env::current_exe().expect("current_exe"), &exe).expect("copy exe");

        let update_dir = dirs.data.join("update");
        std::fs::create_dir_all(&update_dir).expect("mkdir update");
        std::fs::write(update_dir.join("zenpie.exe.pending"), b"v2").expect("write pending");
        let manifest_path = update_dir.join("manifest.json");
        let manifest = zenpie_x::ota::PendingManifest {
            version: "99.0.0".into(),
            family: zenpie_x::ota::AssetFamily::Zenpie,
            entries: vec![zenpie_x::ota::PendingBinary {
                name: "zenpie.exe".into(),
                pending_file: "zenpie.exe.pending".into(),
                target_path: exe.clone(),
                sha256: "0".repeat(64),
            }],
            relaunch_target: Some(exe.clone()),
            relaunch_args: vec!["--gui".into()],
            release_notes: None,
            notes_url: None,
        };
        std::fs::write(
            &manifest_path,
            serde_json::to_vec(&manifest).expect("manifest json"),
        )
        .expect("write manifest");

        let mut cfg =
            zenpie_x::ota::OtaConfig::official(zenpie_x::ota::AssetFamily::Zenpie, "0.0.1");
        cfg.api_base = "https://shutdown-drain-test.invalid/repos/zenpie".into();
        let mut updater = DesktopUpdater::new_with_dirs(cfg, dirs.clone(), exe).expect("updater");
        updater
            .arm_staged(zenpie_x::ota::PreparedUpdate {
                version: "99.0.0".into(),
                manifest_path,
                manifest,
            })
            .expect("arm staged");
        let has_helper = || {
            std::fs::read_dir(&update_dir)
                .expect("read update dir")
                .filter_map(Result::ok)
                .any(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    name != "manifest.json" && name != "zenpie.exe.pending"
                })
        };
        assert!(
            has_helper(),
            "armed helper artifact should exist before drain"
        );

        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let custom_prefs = DesktopPrefs {
            sidebar_collapsed: true,
            ..DesktopPrefs::default()
        };
        cmd_tx
            .send(Command::SaveDesktopPrefs(custom_prefs))
            .expect("queue prefs");
        cmd_tx.send(Command::CloseForTray).expect("queue close");
        drop(cmd_tx);

        let mut closing_for_tray = false;
        let mut opt_updater = Some(updater);
        drain_pending_shutdown_commands(
            &dirs.config,
            &mut closing_for_tray,
            &mut opt_updater,
            &mut cmd_rx,
        );

        assert!(closing_for_tray, "queued CloseForTray must be honored");
        let loaded = DesktopPrefs::load(&dirs.config).0;
        assert!(
            loaded.sidebar_collapsed,
            "queued SaveDesktopPrefs must persist"
        );
        assert!(
            !has_helper(),
            "CloseForTray drain must cancel the armed background helper artifact"
        );
    }
}
