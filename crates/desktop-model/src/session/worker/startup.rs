use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::session::commands_sync::{format_clear_logs_notice, run_recreate_windows_shortcuts};
use crate::session::views::{list_local_only_log_files, open_directory_in_explorer};
use crate::session::{Command, InstanceConnectionState, Update};
use zenpie_x::autostart;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupBackoffOutcome {
    RetryNow,
    Exit,
}

pub fn startup_retry_delay_secs(attempt: u32) -> u64 {
    u64::from(attempt.clamp(1, 3))
}

pub async fn wait_startup_retry_backoff(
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
        &open_directory_in_explorer,
    )
    .await
}

pub async fn wait_startup_retry_backoff_with_opener(
    delay: Duration,
    commands: &mut UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
    autostart_cfg: &zenpie_x::autostart::AutostartConfig,
    logs_dir: Option<&Path>,
    open_dir_fn: &dyn Fn(&Path) -> Result<(), String>,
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
                Some(Command::RecreateWindowsShortcuts) => {
                    run_recreate_windows_shortcuts(tx).await;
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
                Some(Command::RefreshProviderQuota {
                    node_id,
                    plugin_id,
                    provider_id,
                }) => {
                    let _ = tx.send(Update::ProviderQuotaRefreshing {
                        node_id,
                        plugin_id,
                        provider_id,
                        loading: false,
                    });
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

pub fn drain_pending_shutdown_commands(
    config_dir: &Path,
    commands: &mut UnboundedReceiver<Command>,
) {
    while let Ok(cmd) = commands.try_recv() {
        if let Command::SaveDesktopPrefs(prefs) = cmd {
            let _ = prefs.save(config_dir);
        }
    }
}
