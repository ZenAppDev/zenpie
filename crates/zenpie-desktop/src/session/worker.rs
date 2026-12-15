//! 会话主后台循环：本地服务启动、实时 SSE 事件流监听、OTA 后台检查与本机/远程服务器工作区热切换。

mod ota_bg;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::client::{AdminClient, EventStream};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::LocalHost;
use zenpie_api::PeerInfo;
use zenpie_x::ota::UpdateState;

pub(super) use ota_bg::OtaBgEvent;
use ota_bg::{
    IDLE_AUTO_UPDATE_POLL_INTERVAL, handle_ota_bg_event, maybe_auto_apply_when_idle,
    should_poll_idle_auto_update, spawn_background_ota_check,
};

use super::agent_autosync::{AutoResyncContext, AutoResyncScope, spawn_auto_resync_local_agents};
use super::commands::{CommandFlow, dispatch_command};
use super::plugin_sync::{
    ModelsFreshStamp, PluginSyncContext, invalidate_models_fresh_stamp, push_plugins_local,
    spawn_catalog_sync, spawn_ensure_provider_models_fresh,
};
use super::quota_cache::{
    QUOTA_CACHE_TTL, QuotaFetchStamp, invalidate_quota_stamp, spawn_quota_refresh,
};
use super::remote::{
    RemoteHealthEntry, build_workspace_summaries, probe_all_managed_servers, probe_remote_server,
};
use super::views::{
    list_local_only_log_files, live_agent_rows, load_managed_nodes, load_workspace_log_files,
    open_directory_in_explorer, ota_snapshot, push_global_rules, push_monitor_views,
    push_remote_global_rules, push_runtime_views, push_traces, remote_agent_rows,
    session_autostart_config, snapshot, spawn_external_skills_scan,
};
use super::{Command, InstanceConnectionState, Update, WorkspaceTarget};
use crate::autostart;
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::federation::{DesktopNodeRecord, FederationError};
use crate::matrix::Matrix;
use crate::plugins::PluginCenter;
use crate::prefs::DesktopPrefs;
use crate::updater::{DesktopUpdater, IdleAutoUpdateGuard, UpdatePreferences};

/// 存在活跃在途请求时，兜底与网关 `/api/v1/requests/inflight` 对账的周期（空载时完全休眠、零轮询）。
const INFLIGHT_RECONCILE_INTERVAL: Duration = Duration::from_secs(3);

/// 桌面端后台定时检查软件（OTA）更新的轮询周期（1 小时；命中 6 小时本地缓存时零网络请求）。
pub(super) const PERIODIC_OTA_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// 桌面端后台定时同步插件市场索引的轮询周期（30 分钟，对齐插件索引 Fresh TTL）。
pub(super) const PERIODIC_PLUGIN_SYNC_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// 纯函数：判断定时后台软件更新（OTA）检查是否应触发。
///
/// 仅在未禁用自动更新、开启 `auto_check`、无手动检查在途，且当前不处于检查中/下载中/已就绪等待重启状态时返回 `true`。
pub(super) fn should_run_periodic_ota_check(
    auto_disabled: bool,
    auto_check: bool,
    manual_check_in_flight: bool,
    state: &UpdateState,
) -> bool {
    !auto_disabled
        && auto_check
        && !manual_check_in_flight
        && !matches!(
            state,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready(_)
        )
}
/// 后端 SSE 事件到本地视图刷新动作的纯分类映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SseAction {
    RequestPhase,
    Monitor,
    Storage,
    Pipeline,
    Full { refresh_traces: bool },
    Ignore,
}

pub(super) fn classify_sse_event(event: &str) -> SseAction {
    match event {
        "request.phase" => SseAction::RequestPhase,
        "monitor.updated" => SseAction::Monitor,
        "storage.changed" => SseAction::Storage,
        "observer.health_changed" => SseAction::Pipeline,
        "hello" | "resync" => SseAction::Full {
            refresh_traces: true,
        },
        "config.changed"
        | "keypool.changed"
        | "provider.models_updated"
        | "models.policy_updated"
        | "web_search.policy_changed"
        | "network.updated"
        | "router.changed"
        | "mcp.changed"
        | "skills.changed"
        | "skills.updated"
        | "agent_rules.updated"
        | "agent_policies.updated"
        | "plugin.settings_changed"
        | "plugin.state_changed"
        | "plugin.reloaded"
        | "plugin.catalog_updated"
        | "plugin.index_refreshed"
        | "plugin.updates_checked"
        | "plugin.updated"
        | "plugin.rolled_back"
        | "plugin.removed"
        | "plugin.sources_changed"
        | "plugin.exclusive_switched"
        | "peer.state_changed"
        | "peer.catalog_changed"
        | "pipeline.updated"
        | "protocol.updated"
        | "sync.status_changed" => SseAction::Full {
            refresh_traces: false,
        },
        _ => SseAction::Ignore,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StartupBackoffOutcome {
    RetryNow,
    Exit,
}

pub(super) fn startup_retry_delay_secs(attempt: u32) -> u64 {
    u64::from(attempt.clamp(1, 3))
}

pub(super) async fn wait_startup_retry_backoff(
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

pub(super) async fn wait_startup_retry_backoff_with_opener(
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
                        let _ = tx.send(Update::Error("无法定位本地日志目录".into()));
                    }
                }
                Some(Command::ApplySafePluginUpdates) => {
                    let _ = tx.send(Update::SafePluginUpdatesRunning(false));
                    let _ = tx.send(Update::Error("本地服务暂未就绪，请稍后重试".into()));
                }
                Some(_) => {}
            }
        }
    }
}

pub(super) struct WorkspaceRuntime {
    pub(super) dirs: zenpie_x::dirs::Dirs,
    pub(super) config_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) cache_dir: PathBuf,
    pub(super) daemon_path: PathBuf,
    pub(super) autostart_cfg: zenpie_x::autostart::AutostartConfig,
    pub(super) ctl: Option<DaemonCtl>,
    pub(super) local_admin: AdminClient,
    pub(super) local_inference_url: String,
    pub(super) local_daemon_stopped: bool,
    pub(super) local_connection: InstanceConnectionState,
    pub(super) local_version: Option<String>,
    pub(super) local_peers: Vec<PeerInfo>,
    pub(super) host: Arc<LocalHost>,
    pub(super) active_workspace: WorkspaceTarget,
    pub(super) admin: AdminClient,
    pub(super) inference_url: String,
    pub(super) matrix: Matrix,
    pub(super) plugins: PluginCenter,
    pub(super) managed_nodes: Vec<DesktopNodeRecord>,
    pub(super) remote_health: BTreeMap<String, RemoteHealthEntry>,
    pub(super) updater: Option<DesktopUpdater>,
    pub(super) ota_bg_tx: UnboundedSender<OtaBgEvent>,
    pub(super) idle_ota_guard: IdleAutoUpdateGuard,
    pub(super) ui_busy: Arc<AtomicBool>,
    pub(super) last_user_cmd_at: tokio::time::Instant,
    pub(super) manual_check_in_flight: bool,
    pub(super) pending_manual_download: bool,
    pub(super) restarting_for_update: bool,
    pub(super) closing_for_tray: bool,
    pub(super) auto_update_plugins: Arc<AtomicBool>,
    pub(super) plugin_batch_update_in_flight: Arc<AtomicBool>,
    pub(super) quota_in_flight: Arc<AtomicBool>,
    pub(super) last_quota_fetch: QuotaFetchStamp,
    pub(super) models_fresh_in_flight: Arc<AtomicBool>,
    pub(super) last_models_fresh_check: ModelsFreshStamp,
    pub(super) agent_autosync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) stream: Option<EventStream>,
    pub(super) sse_reconnect_at: Option<tokio::time::Instant>,
}

impl WorkspaceRuntime {
    pub(super) fn active_local_host(&self) -> Option<&LocalHost> {
        if self.active_workspace.is_local() {
            Some(&self.host)
        } else {
            None
        }
    }

    pub(super) fn active_local_host_arc(&self) -> Option<Arc<LocalHost>> {
        if self.active_workspace.is_local() {
            Some(Arc::clone(&self.host))
        } else {
            None
        }
    }

    pub(super) fn active_local_logs_dir(&self) -> Option<&Path> {
        if self.active_workspace.is_local() {
            Some(&self.dirs.logs)
        } else {
            None
        }
    }

    pub(super) fn make_sync_ctx(&self, tx: &UnboundedSender<Update>) -> PluginSyncContext {
        PluginSyncContext {
            plugins: self.plugins.clone(),
            admin: self.admin.clone(),
            local_host: self.active_local_host_arc(),
            matrix: self.matrix.clone(),
            config_dir: self.config_dir.clone(),
            data_dir: self.data_dir.clone(),
            tx: tx.clone(),
            auto_update_plugins: Arc::clone(&self.auto_update_plugins),
            batch_update_in_flight: Arc::clone(&self.plugin_batch_update_in_flight),
        }
    }

    pub(super) fn make_auto_resync_ctx(
        &self,
        tx: &UnboundedSender<Update>,
    ) -> Option<AutoResyncContext> {
        self.active_workspace.is_local().then(|| AutoResyncContext {
            admin: self.local_admin.clone(),
            host: Arc::clone(&self.host),
            config_dir: self.config_dir.clone(),
            data_dir: self.data_dir.clone(),
            inference_url: self.local_inference_url.clone(),
            lock: Arc::clone(&self.agent_autosync_lock),
            tx: tx.clone(),
        })
    }

    pub(super) async fn refresh_local_health(&mut self) {
        if self.local_daemon_stopped {
            self.local_connection = InstanceConnectionState::Stopped;
            return;
        }
        match tokio::time::timeout(Duration::from_secs(2), self.local_admin.status()).await {
            Ok(Ok(st)) => {
                self.local_connection = InstanceConnectionState::from_safe_mode(st.safe_mode);
                self.local_version = Some(st.version);
            }
            _ => {
                self.local_connection = InstanceConnectionState::Disconnected;
            }
        }
    }

    pub(super) async fn refresh_local_peers(&mut self) {
        if self.local_daemon_stopped {
            return;
        }
        if let Ok(peers) = self.local_admin.peers().await {
            self.local_peers = peers;
        }
    }

    pub(super) fn emit_workspace_state(&self, tx: &UnboundedSender<Update>) {
        let servers =
            build_workspace_summaries(&self.managed_nodes, &self.local_peers, &self.remote_health);
        let _ = tx.send(Update::LocalServiceState {
            state: self.local_connection,
            version: self.local_version.clone(),
        });
        let _ = tx.send(Update::WorkspaceState {
            active: self.active_workspace.clone(),
            local_inference_url: self.local_inference_url.clone(),
            servers,
        });
    }

    fn persist_workspace_scope(&self) {
        let (mut prefs, _) = DesktopPrefs::load(&self.config_dir);
        let next_key = self.active_workspace.to_scope_key();
        if prefs.last_scope != next_key {
            prefs.last_scope = next_key;
            let _ = prefs.save(&self.config_dir);
        }
    }

    /// 将当前桌面端会话的工作区切换至 `本机` 或某台受管 `远程服务器`（重指 `AdminClient` 与实时 SSE 流）。
    pub(super) async fn switch_workspace(
        &mut self,
        target: WorkspaceTarget,
        announce: bool,
        tx: &UnboundedSender<Update>,
    ) -> Result<(), String> {
        match target {
            WorkspaceTarget::Local => {
                self.active_workspace = WorkspaceTarget::Local;
                self.admin = self.local_admin.clone();
                self.inference_url = self.local_inference_url.clone();
                self.matrix = Matrix::new(self.admin.clone(), Some(Arc::clone(&self.host)));
                self.plugins = PluginCenter::new(
                    self.admin.clone(),
                    Some(Arc::clone(&self.host)),
                    self.data_dir.clone(),
                    self.cache_dir.clone(),
                );
                self.stream = None;
                self.sse_reconnect_at = None;
                let _ = tx.send(Update::SseConnected(false));
                self.persist_workspace_scope();
                self.refresh_local_health().await;
                self.refresh_local_peers().await;
                self.emit_workspace_state(tx);

                push_global_rules(&self.config_dir, tx);
                crate::agent_labels::refresh_from_local_host_async(&self.host).await;
                let _ = tx.send(Update::Agents(
                    live_agent_rows(&self.host, &self.config_dir, &self.data_dir).await,
                ));
                if let Ok(s) = snapshot(&self.admin, Some(&self.host), &self.matrix).await {
                    let _ = tx.send(s);
                }
                spawn_external_skills_scan(&self.host, tx);
                push_plugins_local(&self.plugins, false, tx).await;
                push_runtime_views(&self.admin, Some(&self.host), &self.data_dir, tx).await;
                invalidate_quota_stamp(&self.last_quota_fetch);
                spawn_quota_refresh(
                    self.admin.clone(),
                    tx.clone(),
                    Arc::clone(&self.quota_in_flight),
                    Arc::clone(&self.last_quota_fetch),
                    false,
                    false,
                );
                invalidate_models_fresh_stamp(&self.last_models_fresh_check);
                spawn_ensure_provider_models_fresh(
                    self.admin.clone(),
                    Some(Arc::clone(&self.host)),
                    self.data_dir.clone(),
                    tx.clone(),
                    Arc::clone(&self.models_fresh_in_flight),
                    Arc::clone(&self.last_models_fresh_check),
                );
                let _ = tx.send(Update::LogFiles(
                    load_workspace_log_files(&self.admin, Some(&self.dirs.logs)).await,
                ));
                push_traces(&self.admin, &self.managed_nodes, tx).await;
                if announce {
                    let _ = tx.send(Update::Notice("已切回本机服务".into()));
                }
                Ok(())
            }
            WorkspaceTarget::Remote(id) => {
                let Some(record) = self.managed_nodes.iter().find(|r| r.id == id).cloned() else {
                    return Err(FederationError::UnknownNode(id).to_string());
                };
                let (Some(admin_url), Some(admin_key)) =
                    (record.admin_url.clone(), record.admin_key.clone())
                else {
                    return Err(FederationError::ReadOnlyNode(record.name).to_string());
                };
                if admin_url.trim().is_empty() || admin_key.trim().is_empty() {
                    return Err(FederationError::ReadOnlyNode(record.name).to_string());
                }

                let probe = match probe_remote_server(
                    &admin_url,
                    &admin_key,
                    Some(&self.local_admin),
                )
                .await
                {
                    Ok(rep) => {
                        self.remote_health.insert(
                            record.id.clone(),
                            RemoteHealthEntry {
                                online: true,
                                latency_ms: Some(rep.latency_ms),
                                version: Some(rep.version.clone()),
                                last_error: None,
                            },
                        );
                        rep
                    }
                    Err(err) => {
                        self.remote_health.insert(
                            record.id.clone(),
                            RemoteHealthEntry {
                                online: false,
                                latency_ms: None,
                                version: None,
                                last_error: Some(err.clone()),
                            },
                        );
                        self.emit_workspace_state(tx);
                        return Err(format!("无法连接远程服务器「{}」：{err}", record.name));
                    }
                };

                let remote_client = self
                    .local_admin
                    .with_shared_http(probe.admin_url.clone(), admin_key);

                self.active_workspace = WorkspaceTarget::Remote(record.id.clone());
                self.admin = remote_client;
                self.inference_url = probe.inference_url;
                self.matrix = Matrix::new(self.admin.clone(), None);
                self.plugins = PluginCenter::new(
                    self.admin.clone(),
                    None,
                    self.data_dir.clone(),
                    self.cache_dir.clone(),
                );
                self.stream = None;
                self.sse_reconnect_at = None;
                let _ = tx.send(Update::SseConnected(false));
                self.persist_workspace_scope();
                self.emit_workspace_state(tx);

                let _ = tx.send(Update::ExternalSkills(Vec::new()));
                let _ = tx.send(Update::ExternalSkillsLoading(false));
                push_remote_global_rules(&self.admin, tx).await;
                let _ = tx.send(Update::Agents(
                    remote_agent_rows(&self.admin, &self.host, &self.data_dir).await,
                ));
                if let Ok(s) = snapshot(&self.admin, None, &self.matrix).await {
                    let _ = tx.send(s);
                }
                push_plugins_local(&self.plugins, false, tx).await;
                push_runtime_views(&self.admin, None, &self.data_dir, tx).await;
                invalidate_quota_stamp(&self.last_quota_fetch);
                spawn_quota_refresh(
                    self.admin.clone(),
                    tx.clone(),
                    Arc::clone(&self.quota_in_flight),
                    Arc::clone(&self.last_quota_fetch),
                    false,
                    false,
                );
                invalidate_models_fresh_stamp(&self.last_models_fresh_check);
                spawn_ensure_provider_models_fresh(
                    self.admin.clone(),
                    None,
                    self.data_dir.clone(),
                    tx.clone(),
                    Arc::clone(&self.models_fresh_in_flight),
                    Arc::clone(&self.last_models_fresh_check),
                );
                let _ = tx.send(Update::LogFiles(
                    load_workspace_log_files(&self.admin, None).await,
                ));
                push_traces(&self.admin, &[], tx).await;
                if announce {
                    let _ = tx.send(Update::Notice(format!(
                        "已切换到远程服务器「{}」（{} ms）",
                        record.name, probe.latency_ms
                    )));
                }
                Ok(())
            }
        }
    }
}

pub(super) async fn run(
    mut commands: UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
    ui_busy: Arc<AtomicBool>,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let autostart_cfg = session_autostart_config(&exe);
    let _ = tx.send(Update::Autostart(
        autostart::is_enabled(&autostart_cfg).unwrap_or(false),
    ));
    let fallback_logs_dir = zenpie_x::dirs::Dirs::resolve(None).ok().map(|d| d.logs);

    let daemon_path = exe.clone();
    let mut start_attempt: u32 = 0;
    let ctl = loop {
        match DaemonCtl::start(&DaemonOptions::new(daemon_path.clone())).await {
            Ok(c) => break c,
            Err(e) => {
                start_attempt = start_attempt.saturating_add(1);
                if start_attempt == 1
                    && let Some(dir) = fallback_logs_dir.as_deref()
                {
                    let d = dir.to_path_buf();
                    if let Ok(files) =
                        tokio::task::spawn_blocking(move || list_local_only_log_files(&d)).await
                    {
                        let _ = tx.send(Update::LogFiles(files));
                    }
                }
                let delay = Duration::from_secs(startup_retry_delay_secs(start_attempt));
                let _ = tx.send(Update::LocalServiceState {
                    state: InstanceConnectionState::Disconnected,
                    version: None,
                });
                if tx
                    .send(Update::Error(format!(
                        "本地服务暂未就绪，正在自动重试：{e}"
                    )))
                    .is_err()
                {
                    return Ok(());
                }
                if wait_startup_retry_backoff(
                    delay,
                    &mut commands,
                    tx,
                    &autostart_cfg,
                    fallback_logs_dir.as_deref(),
                )
                .await
                    == StartupBackoffOutcome::Exit
                {
                    return Ok(());
                }
            }
        }
    };
    let recovered_after_retry = start_attempt > 0;
    let dirs = ctl.dirs().clone();
    let _ = tx.send(Update::InstallInfo(
        crate::win_install::windows_install_info(&dirs),
    ));
    let config_dir = dirs.config.clone();
    let data_dir = dirs.data.clone();
    let cache_dir = dirs.cache.clone();
    let local_inference_url = ctl.inference_url().to_string();
    let local_admin = ctl.admin().clone();

    let (loaded_prefs, quarantined) = DesktopPrefs::load(&config_dir);
    let initial_scope = WorkspaceTarget::from_scope_key(&loaded_prefs.last_scope);
    let _ = tx.send(Update::DesktopPrefs(loaded_prefs));
    if let Some(backup) = quarantined {
        let _ = tx.send(Update::Notice(format!(
            "desktop.json 已损坏并备份至 {}，已恢复默认布局",
            backup
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("backup")
        )));
    }

    let host =
        Arc::new(LocalHost::open_for_current_user_dirs(dirs.clone()).map_err(|e| e.to_string())?);
    host.refresh().await.map_err(|e| e.to_string())?;
    let matrix = Matrix::new(local_admin.clone(), Some(Arc::clone(&host)));
    let plugins = PluginCenter::new(
        local_admin.clone(),
        Some(Arc::clone(&host)),
        data_dir.clone(),
        cache_dir.clone(),
    );

    let managed_nodes = load_managed_nodes(data_dir.clone()).await;
    let initial_local_status = local_admin.status().await.ok();
    let initial_local_connection = initial_local_status
        .as_ref()
        .map_or(InstanceConnectionState::Running, |s| {
            InstanceConnectionState::from_safe_mode(s.safe_mode)
        });
    let initial_local_version = initial_local_status.map(|s| s.version);
    let local_peers = local_admin.peers().await.unwrap_or_default();

    let mut updater = DesktopUpdater::for_current_process_dirs(dirs.clone()).ok();
    let hydrated_ota = updater
        .as_mut()
        .is_some_and(DesktopUpdater::hydrate_from_shared_or_staged);
    if let Some(u) = &updater {
        let _ = tx.send(Update::Ota(ota_snapshot(u)));
    }
    let auto_update_plugins = Arc::new(AtomicBool::new(updater.as_ref().map_or_else(
        || UpdatePreferences::load_from_dirs(&dirs).auto_update_plugins,
        |u| u.prefs().auto_update_plugins,
    )));
    let (ota_bg_tx, mut ota_bg_rx) = unbounded_channel::<OtaBgEvent>();

    let mut rt = WorkspaceRuntime {
        dirs: dirs.clone(),
        config_dir: config_dir.clone(),
        data_dir: data_dir.clone(),
        cache_dir,
        daemon_path,
        autostart_cfg,
        ctl: Some(ctl),
        local_admin: local_admin.clone(),
        local_inference_url: local_inference_url.clone(),
        local_daemon_stopped: false,
        local_connection: initial_local_connection,
        local_version: initial_local_version,
        local_peers,
        host: Arc::clone(&host),
        active_workspace: WorkspaceTarget::Local,
        admin: local_admin,
        inference_url: local_inference_url,
        matrix,
        plugins,
        managed_nodes,
        remote_health: BTreeMap::new(),
        updater,
        ota_bg_tx: ota_bg_tx.clone(),
        idle_ota_guard: IdleAutoUpdateGuard::default(),
        ui_busy,
        last_user_cmd_at: tokio::time::Instant::now(),
        manual_check_in_flight: false,
        pending_manual_download: false,
        restarting_for_update: false,
        closing_for_tray: false,
        auto_update_plugins,
        plugin_batch_update_in_flight: Arc::new(AtomicBool::new(false)),
        quota_in_flight: Arc::new(AtomicBool::new(false)),
        last_quota_fetch: Arc::new(Mutex::new(None)),
        models_fresh_in_flight: Arc::new(AtomicBool::new(false)),
        last_models_fresh_check: Arc::new(Mutex::new(None)),
        agent_autosync_lock: Arc::new(tokio::sync::Mutex::new(())),
        stream: None,
        sse_reconnect_at: None,
    };

    // 首帧立即推送本地状态与工作区列表
    rt.emit_workspace_state(tx);
    push_global_rules(&rt.config_dir, tx);
    crate::agent_labels::refresh_from_local_host_async(&rt.host).await;
    let _ = tx.send(Update::Agents(
        live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
    ));
    if let Ok(s) = snapshot(&rt.admin, Some(&rt.host), &rt.matrix).await {
        let _ = tx.send(s);
    }
    spawn_external_skills_scan(&rt.host, tx);
    push_plugins_local(&rt.plugins, false, tx).await;
    push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
    spawn_quota_refresh(
        rt.admin.clone(),
        tx.clone(),
        Arc::clone(&rt.quota_in_flight),
        Arc::clone(&rt.last_quota_fetch),
        false,
        false,
    );
    let _ = tx.send(Update::LogFiles(
        load_workspace_log_files(&rt.admin, Some(&rt.dirs.logs)).await,
    ));
    if recovered_after_retry {
        let _ = tx.send(Update::Notice("本地服务已就绪".into()));
    }

    // 若上次退出时聚焦在某台受管远程服务器，尝试平滑恢复；若服务器离线则自动回退本机，绝不卡住首帧
    if !initial_scope.is_local()
        && let Err(err) = rt.switch_workspace(initial_scope, false, tx).await
    {
        let _ = tx.send(Update::Notice(format!("{err}，已自动切回本机服务")));
    }

    // Phase 1：冷启动后台延后任务（1.5s 后异步运行 SWR 索引同步、模型目录保鲜、远程服务器在线状态探测与 6h 缓存 OTA 检查）
    {
        let bg_ctx = rt.make_sync_ctx(tx);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            spawn_catalog_sync(bg_ctx, false, false);
        });
    }
    {
        let bg_admin = rt.admin.clone();
        let bg_host = rt.active_local_host_arc();
        let bg_data = rt.data_dir.clone();
        let bg_tx = tx.clone();
        let bg_in_flight = Arc::clone(&rt.models_fresh_in_flight);
        let bg_stamp = Arc::clone(&rt.last_models_fresh_check);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            spawn_ensure_provider_models_fresh(
                bg_admin,
                bg_host,
                bg_data,
                bg_tx,
                bg_in_flight,
                bg_stamp,
            );
        });
    }
    if !rt.managed_nodes.is_empty() {
        let cmd_probe_nodes = rt.managed_nodes.clone();
        let probe_tx = tx.clone();
        let active_clone = rt.active_workspace.clone();
        let local_inf_clone = rt.local_inference_url.clone();
        let peers_clone = rt.local_peers.clone();
        let probe_http = rt.local_admin.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            let health = probe_all_managed_servers(&cmd_probe_nodes, Some(&probe_http)).await;
            let servers = build_workspace_summaries(&cmd_probe_nodes, &peers_clone, &health);
            let _ = probe_tx.send(Update::WorkspaceState {
                active: active_clone,
                local_inference_url: local_inf_clone,
                servers,
            });
        });
    }
    if !hydrated_ota
        && let Some(u) = &rt.updater
        && !DesktopUpdater::auto_disabled()
        && u.prefs().auto_check
    {
        spawn_background_ota_check(u, &dirs, &ota_bg_tx, Some(Duration::from_millis(1500)));
    }

    let mut quota_interval = tokio::time::interval(QUOTA_CACHE_TTL);
    quota_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate t=0 tick (initial startup refresh was already dispatched above).
    quota_interval.tick().await;

    let mut ota_check_interval = tokio::time::interval(PERIODIC_OTA_CHECK_INTERVAL);
    ota_check_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ota_check_interval.tick().await;

    let mut idle_ota_interval = tokio::time::interval(IDLE_AUTO_UPDATE_POLL_INTERVAL);
    idle_ota_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    idle_ota_interval.tick().await;

    let mut plugin_sync_interval = tokio::time::interval(PERIODIC_PLUGIN_SYNC_INTERVAL);
    plugin_sync_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    plugin_sync_interval.tick().await;

    let mut inflight_reconcile_interval = tokio::time::interval(INFLIGHT_RECONCILE_INTERVAL);
    inflight_reconcile_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    inflight_reconcile_interval.tick().await;
    let mut active_inflight_ids: BTreeSet<String> = BTreeSet::new();

    loop {
        let local_intentionally_stopped = rt.active_workspace.is_local() && rt.local_daemon_stopped;
        if !local_intentionally_stopped
            && rt.stream.is_none()
            && rt
                .sse_reconnect_at
                .is_none_or(|at| tokio::time::Instant::now() >= at)
        {
            match tokio::time::timeout(Duration::from_secs(5), rt.admin.events()).await {
                Ok(Ok(s)) => {
                    rt.stream = Some(s);
                    rt.sse_reconnect_at = None;
                    if rt.active_workspace.is_local() && !rt.local_connection.is_online() {
                        rt.refresh_local_health().await;
                        let _ = tx.send(Update::LocalServiceState {
                            state: rt.local_connection,
                            version: rt.local_version.clone(),
                        });
                    }
                    let _ = tx.send(Update::SseConnected(true));
                    // Hydrate active_inflight_ids immediately on cold-start & SSE reconnect
                    // (and evict any flights that finished or were cancelled while disconnected).
                    super::runtime_views::reconcile_inflight_snapshot(
                        &rt.admin,
                        &mut active_inflight_ids,
                        tx,
                    )
                    .await;
                }
                Ok(Err(e)) => {
                    if rt.active_workspace.is_local() {
                        rt.local_connection = InstanceConnectionState::Disconnected;
                    } else if let Some(id) = rt.active_workspace.remote_id()
                        && let Some(h) = rt.remote_health.get_mut(id)
                    {
                        h.online = false;
                    }
                    let _ = tx.send(Update::SseConnected(false));
                    let _ = tx.send(Update::ActiveConnectionLost);
                    if tx.send(Update::Error(e.to_string())).is_err() {
                        break;
                    }
                    rt.sse_reconnect_at =
                        Some(tokio::time::Instant::now() + Duration::from_secs(2));
                }
                Err(_) => {
                    if rt.active_workspace.is_local() {
                        rt.local_connection = InstanceConnectionState::Disconnected;
                    } else if let Some(id) = rt.active_workspace.remote_id()
                        && let Some(h) = rt.remote_health.get_mut(id)
                    {
                        h.online = false;
                    }
                    let _ = tx.send(Update::SseConnected(false));
                    let _ = tx.send(Update::ActiveConnectionLost);
                    if tx
                        .send(Update::Error("连接实时事件流超时，正在自动重试…".into()))
                        .is_err()
                    {
                        break;
                    }
                    rt.sse_reconnect_at =
                        Some(tokio::time::Instant::now() + Duration::from_secs(2));
                }
            }
        }
        let reconnect_deadline = rt.sse_reconnect_at;
        let has_stream = rt.stream.is_some();
        let has_active_inflight = has_stream && !active_inflight_ids.is_empty();
        let poll_idle_ota = should_poll_idle_auto_update(&rt);
        tokio::select! {
            _ = tx.closed() => break,
            _ = idle_ota_interval.tick(), if poll_idle_ota => {
                if maybe_auto_apply_when_idle(&mut rt, tx).await {
                    break;
                }
            }
            _ = inflight_reconcile_interval.tick(), if has_active_inflight => {
                super::runtime_views::reconcile_inflight_snapshot(
                    &rt.admin,
                    &mut active_inflight_ids,
                    tx,
                )
                .await;
            }
            _ = async {
                if let Some(at) = reconnect_deadline {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if !has_stream => {}
            _ = quota_interval.tick() => {
                spawn_quota_refresh(
                    rt.admin.clone(),
                    tx.clone(),
                    Arc::clone(&rt.quota_in_flight),
                    Arc::clone(&rt.last_quota_fetch),
                    false,
                    false,
                );
            }
            _ = ota_check_interval.tick() => {
                if let Some(u) = &rt.updater
                    && should_run_periodic_ota_check(
                        DesktopUpdater::auto_disabled(),
                        u.prefs().auto_check,
                        rt.manual_check_in_flight,
                        u.state(),
                    )
                {
                    spawn_background_ota_check(u, &rt.dirs, &rt.ota_bg_tx, None);
                }
            }
            _ = plugin_sync_interval.tick() => {
                spawn_catalog_sync(rt.make_sync_ctx(tx), false, false);
            }
            Some(bg) = ota_bg_rx.recv() => {
                handle_ota_bg_event(&mut rt, bg, tx);
            }
            req = commands.recv() => {
                let Some(cmd) = req else { break };
                rt.last_user_cmd_at = tokio::time::Instant::now();
                if Box::pin(dispatch_command(&mut rt, cmd, tx)).await == CommandFlow::Break {
                    break;
                }
            }
            ev = async {
                match rt.stream.as_mut() {
                    Some(sse) => sse.next().await,
                    None => std::future::pending().await,
                }
            }, if has_stream => match ev {
                Some(Ok(e)) => match classify_sse_event(&e.event) {
                    SseAction::RequestPhase => {
                        if let Ok(flight) =
                            serde_json::from_value::<zenpie_api::InFlightRequest>(e.data)
                        {
                            if flight.phase.is_terminal() {
                                active_inflight_ids.remove(&flight.request_id);
                            } else if !flight.request_id.trim().is_empty() {
                                active_inflight_ids.insert(flight.request_id.clone());
                            }
                            let _ = tx.send(Update::RequestPhaseEvent(flight));
                        }
                    }
                    SseAction::Monitor => {
                        let trace_nodes: &[DesktopNodeRecord] = if rt.active_workspace.is_local() {
                            &rt.managed_nodes
                        } else {
                            &[]
                        };
                        push_monitor_views(&rt.admin, rt.active_local_host(), trace_nodes, tx).await;
                    }
                    SseAction::Storage => {
                        if let Ok(stats) = rt.admin.storage_stats().await {
                            let _ = tx.send(Update::Storage(stats));
                        }
                    }
                    SseAction::Pipeline => {
                        if let Ok(pipeline) = rt.admin.pipeline().await {
                            let _ = tx.send(Update::Pipeline(pipeline));
                        }
                    }
                    SseAction::Full { refresh_traces } => {
                        let update = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix)
                            .await
                            .unwrap_or_else(Update::Error);
                        if tx.send(update).is_err() { break; }
                        if rt.active_workspace.is_local() {
                            push_global_rules(&rt.config_dir, tx);
                            crate::agent_labels::refresh_from_local_host_async(&rt.host).await;
                            let _ = tx.send(Update::Agents(
                                live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
                            ));
                            spawn_external_skills_scan(&rt.host, tx);
                            rt.refresh_local_peers().await;
                            rt.emit_workspace_state(tx);
                        } else {
                            push_remote_global_rules(&rt.admin, tx).await;
                            let _ = tx.send(Update::Agents(
                                remote_agent_rows(&rt.admin, &rt.host, &rt.data_dir).await,
                            ));
                        }
                        push_runtime_views(
                            &rt.admin,
                            rt.active_local_host(),
                            &rt.data_dir,
                            tx,
                        )
                        .await;
                        if refresh_traces {
                            if rt.active_workspace.is_local() {
                                rt.managed_nodes = load_managed_nodes(rt.data_dir.clone()).await;
                                rt.emit_workspace_state(tx);
                                push_traces(&rt.admin, &rt.managed_nodes, tx).await;
                            } else {
                                push_traces(&rt.admin, &[], tx).await;
                            }
                        }
                        push_plugins_local(&rt.plugins, false, tx).await;
                        if let Some(scope) = AutoResyncScope::for_sse_event(&e.event)
                            && let Some(ctx) = rt.make_auto_resync_ctx(tx)
                        {
                            spawn_auto_resync_local_agents(ctx, scope, None);
                        }
                    }
                    SseAction::Ignore => {}
                },
                _ => {
                    rt.stream = None;
                    active_inflight_ids.clear();
                    rt.sse_reconnect_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
                    let _ = tx.send(Update::SseConnected(false));
                    if !(rt.active_workspace.is_local() && rt.local_daemon_stopped)
                        && !matches!(
                            tokio::time::timeout(Duration::from_millis(800), rt.admin.status())
                                .await,
                            Ok(Ok(_))
                        )
                    {
                        if rt.active_workspace.is_local() {
                            rt.local_connection = InstanceConnectionState::Disconnected;
                        } else if let Some(id) = rt.active_workspace.remote_id()
                            && let Some(h) = rt.remote_health.get_mut(id)
                        {
                            h.online = false;
                        }
                        let _ = tx.send(Update::ActiveConnectionLost);
                    }
                }
            }
        }
    }

    if !rt.restarting_for_update
        && !rt.closing_for_tray
        && let Some(u) = &mut rt.updater
        && u.is_ready()
    {
        if let Some(c) = rt.ctl.take() {
            let _ = c.stop().await;
        }
        u.keep_armed_until_exit();
    }
    Ok(())
}
