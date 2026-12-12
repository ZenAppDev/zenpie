use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::client::AdminClient;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::LocalHost;
use zenpie_x::autostart;
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::UpdateState;

use super::agent_autosync::{AutoResyncContext, AutoResyncScope, spawn_auto_resync_local_agents};
use super::models::snapshot;
use super::types::{Command, OtaBgEvent, SseAction, Update, classify_sse_event};
use super::views::{
    load_managed_nodes, load_merged_log_files, manual_ota_check_feedback, ota_snapshot,
    push_agents_if_probed, push_global_rules, push_monitor_views, push_plugins_local,
    push_runtime_views, push_traces, session_autostart_config, spawn_catalog_sync,
};
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::federation::DesktopNodeRecord;
use crate::matrix::{Matrix, MatrixRow};
use crate::plugins::PluginCenter;
use crate::prefs::DesktopPrefs;
use crate::updater::DesktopUpdater;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandOutcome {
    Continue,
    ResetStream,
    Break,
}

pub(super) struct SessionState {
    pub(super) autostart_cfg: zenpie_x::autostart::AutostartConfig,
    pub(super) daemon_path: PathBuf,
    pub(super) dirs: Dirs,
    pub(super) config_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) cache_dir: PathBuf,
    pub(super) inference_url: String,
    pub(super) admin: AdminClient,
    pub(super) ctl: Option<DaemonCtl>,
    pub(super) current_prefs: DesktopPrefs,
    pub(super) host: Arc<LocalHost>,
    pub(super) matrix: Matrix,
    pub(super) plugins: PluginCenter,
    pub(super) managed_nodes: Vec<DesktopNodeRecord>,
    pub(super) remote_skills_cache: Arc<tokio::sync::Mutex<HashMap<String, Vec<MatrixRow>>>>,
    pub(super) updater: Option<DesktopUpdater>,
    pub(super) ota_bg_tx: UnboundedSender<OtaBgEvent>,
    pub(super) restarting_for_update: bool,
    pub(super) closing_for_tray: bool,
    pub(super) manual_check_in_flight: bool,
    pub(super) pending_manual_download: bool,
    pub(super) quota_in_flight: Arc<AtomicBool>,
    pub(super) agent_autosync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) auto_sync_enabled: Arc<AtomicBool>,
    pub(super) auto_sync_epoch: Arc<AtomicU64>,
}

impl SessionState {
    pub(super) async fn take_snapshot(&self) -> Result<Update, String> {
        snapshot(
            &self.admin,
            &self.host,
            &self.matrix,
            &self.managed_nodes,
            &self.remote_skills_cache,
        )
        .await
    }

    pub(super) fn invalidate_auto_sync(&self) {
        self.auto_sync_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn make_auto_resync_ctx(
        &self,
        tx: &UnboundedSender<Update>,
    ) -> Option<AutoResyncContext> {
        (self.current_prefs.auto_sync_agents && self.current_prefs.agents_probed).then(|| {
            AutoResyncContext {
                admin: self.admin.clone(),
                host: Arc::clone(&self.host),
                config_dir: self.config_dir.clone(),
                data_dir: self.data_dir.clone(),
                inference_url: self.inference_url.clone(),
                lock: Arc::clone(&self.agent_autosync_lock),
                enabled: Arc::clone(&self.auto_sync_enabled),
                epoch: Arc::clone(&self.auto_sync_epoch),
                tx: tx.clone(),
            }
        })
    }

    pub(super) fn trigger_auto_resync(
        &self,
        scope: AutoResyncScope,
        only_plugin_id: Option<String>,
        tx: &UnboundedSender<Update>,
    ) {
        if let Some(ctx) = self.make_auto_resync_ctx(tx) {
            spawn_auto_resync_local_agents(ctx, scope, only_plugin_id);
        }
    }

    fn handle_ota_bg(&mut self, bg: OtaBgEvent, tx: &UnboundedSender<Update>) {
        let Some(u) = &mut self.updater else {
            return;
        };
        let current_gen = u.channel_generation();
        match bg {
            OtaBgEvent::Checked {
                manual,
                generation,
                result,
            } => {
                if generation != current_gen {
                    if manual {
                        self.manual_check_in_flight = false;
                    }
                    return;
                }
                if !manual && self.manual_check_in_flight {
                    return;
                }
                if manual {
                    self.manual_check_in_flight = false;
                }
                let _ = u.apply_check_result(result);
                let _ = tx.send(Update::Ota(ota_snapshot(u)));
                let auto_download_offer = if u.prefs().auto_download
                    && let UpdateState::Available(offer) = u.state().clone()
                    && (!offer.is_prerelease || u.prefs().channel.allows_prereleases())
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
                    let dl_gen = u.channel_generation();
                    match u.begin_background_download(version.clone()) {
                        Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
                            let _ = tx.send(Update::Ota(ota_snapshot(u)));
                            let bg_ota_tx = self.ota_bg_tx.clone();
                            tokio::spawn(async move {
                                let result = zenpie_x::ota::download_and_stage(
                                    &dl_client, &dl_cfg, &offer, &dl_data, &dl_target,
                                )
                                .await;
                                let _ = bg_ota_tx.send(OtaBgEvent::Staged {
                                    manual,
                                    generation: dl_gen,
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
                generation,
                version,
                result: Ok(prepared),
            } => {
                if generation != current_gen
                    || (prepared.version.contains('-') && !u.prefs().channel.allows_prereleases())
                {
                    let _ = std::fs::remove_file(&prepared.manifest_path);
                    self.pending_manual_download = false;
                    return;
                }
                let is_manual = manual || std::mem::take(&mut self.pending_manual_download);
                match u.arm_staged(prepared) {
                    Ok(prep) => {
                        let ready_ver = prep.version.clone();
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        if is_manual {
                            let _ = tx.send(Update::Notice(format!(
                                "更新包 v{ready_ver} 已校验就绪，点击「重启并应用更新」"
                            )));
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        if is_manual {
                            let _ =
                                tx.send(Update::Error(format!("准备更新包 v{version} 失败：{e}")));
                        }
                    }
                }
            }
            OtaBgEvent::Staged {
                manual,
                generation,
                version,
                result: Err(e),
            } => {
                if generation != current_gen {
                    self.pending_manual_download = false;
                    return;
                }
                let is_manual = manual || std::mem::take(&mut self.pending_manual_download);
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

    async fn handle_command(
        &mut self,
        cmd: Command,
        tx: &UnboundedSender<Update>,
    ) -> CommandOutcome {
        match cmd {
            Command::HubRequest { tag, request } => {
                self.cmd_hub_request(tag, request, tx).await;
            }
            Command::ProbeLocalAgents => {
                self.cmd_probe_local_agents(tx).await;
            }
            Command::SaveMatrix(row) => {
                self.cmd_save_matrix(row, tx).await;
            }
            Command::SaveMatrixBatch(rows) => {
                self.cmd_save_matrix_batch(rows, tx).await;
            }
            Command::RefreshProviderQuotas => {
                self.cmd_refresh_provider_quotas(tx);
            }
            Command::SyncPlugins { force, mark_seen } => {
                spawn_catalog_sync(self.plugins.clone(), tx.clone(), force, mark_seen);
            }
            Command::SaveDesktopPrefs(prefs) => {
                self.cmd_save_desktop_prefs(prefs, tx);
            }
            Command::ClearCache => {
                self.cmd_clear_cache(tx).await;
            }
            Command::PreviewUpdate { id, host } => {
                self.cmd_preview_update(id, host, tx).await;
            }
            Command::PreviewInstall {
                request_id,
                id,
                source,
                host,
            } => {
                self.cmd_preview_install(request_id, id, source, host, tx);
            }
            Command::ConfirmApply {
                dialog,
                confirmed_sha256,
                enable_after_install,
            } => {
                self.cmd_confirm_apply(dialog, confirmed_sha256, enable_after_install, tx)
                    .await;
            }
            Command::DeleteRemoteNodeSkill { node_id, skill_id } => {
                self.cmd_delete_remote_node_skill(node_id, skill_id, tx)
                    .await;
            }
            cmd @ (Command::Rollback { .. }
            | Command::RemovePlugin { .. }
            | Command::SetPluginEnabled { .. }
            | Command::SwitchExclusive { .. }
            | Command::SetPluginPinned { .. }
            | Command::ReloadPlugin { .. }
            | Command::ConfirmPlugin { .. }) => {
                self.cmd_plugin_lifecycle(cmd, tx).await;
            }
            Command::PluginAction { request, reply } => {
                self.cmd_plugin_action(request, reply, tx).await;
            }
            Command::LoadPluginSources => {
                self.cmd_load_plugin_sources(tx).await;
            }
            Command::AddPluginSource {
                id,
                repository,
                index_url,
            } => {
                self.cmd_add_plugin_source(id, repository, index_url, tx)
                    .await;
            }
            Command::RemovePluginSource { id } => {
                self.cmd_remove_plugin_source(id, tx).await;
            }
            Command::PreviewInstallPluginRepo { repository } => {
                self.cmd_preview_install_plugin_repo(repository, tx).await;
            }
            Command::BatchSafeUpdatePlugins => {
                self.cmd_batch_safe_update_plugins(tx).await;
            }
            Command::ProbePeer { id } => {
                self.cmd_probe_peer(id, tx).await;
            }
            Command::PairRemoteUri(uri) => {
                self.cmd_pair_remote_uri(uri, tx).await;
            }
            Command::AddPeer(req) => {
                self.cmd_add_peer(req, tx).await;
            }
            Command::UpdatePeer { id, req } => {
                self.cmd_update_peer(id, req, tx).await;
            }
            Command::RemovePeer { id } => {
                self.cmd_remove_peer(id, tx).await;
            }
            Command::CreateApiKey(req) => {
                self.cmd_create_api_key(req, tx).await;
            }
            Command::RemoveApiKey { id } => {
                self.cmd_remove_api_key(id, tx).await;
            }
            Command::CreateAdminKey { label } => {
                self.cmd_create_admin_key(label, tx).await;
            }
            Command::RemoveAdminKey { id } => {
                self.cmd_remove_admin_key(id, tx).await;
            }
            cmd @ (Command::AddZoneProfile(_)
            | Command::UpdateZoneProfile(_)
            | Command::RemoveZoneProfile { .. }) => {
                self.cmd_zone_profile(cmd, tx).await;
            }
            Command::RestartDaemon => {
                return self.cmd_restart_daemon(tx).await;
            }
            Command::ShutdownDaemon => {
                return self.cmd_shutdown_daemon(tx).await;
            }
            Command::SetPoolStrategy {
                plugin,
                pool,
                strategy,
            } => {
                self.cmd_set_pool_strategy(plugin, pool, strategy, tx).await;
            }
            Command::RemovePoolKey {
                plugin,
                pool,
                key_id,
            } => {
                self.cmd_remove_pool_key(plugin, pool, key_id, tx).await;
            }
            Command::RefreshProviderModels {
                plugin_id,
                provider_id,
                sync_routes,
            } => {
                self.cmd_refresh_provider_models(plugin_id, provider_id, sync_routes, tx);
            }
            Command::TestMcpServer { id } => {
                self.cmd_test_mcp_server(id, tx);
            }
            Command::DeleteMcpServer { id } => {
                self.cmd_delete_mcp_server(id, tx).await;
            }
            Command::SavePipeline(cfg) => {
                self.cmd_save_pipeline(cfg, tx).await;
            }
            Command::SaveProtocol(cfg) => {
                self.cmd_save_protocol(cfg, tx).await;
            }
            Command::FlushObserver { id } => {
                self.cmd_flush_observer(id, tx).await;
            }
            Command::SaveGlobalRules { content } => {
                self.cmd_save_global_rules(content, tx).await;
            }
            Command::SaveAgentSyncPolicy { plugin_id, policy } => {
                self.cmd_save_agent_sync_policy(plugin_id, policy, tx).await;
            }
            Command::PlanAgentSync { plugin_id, policy } => {
                self.cmd_plan_agent_sync(plugin_id, policy, tx).await;
            }
            Command::PlanAgentSyncWithDrift {
                plugin_id,
                policy,
                skip_paths,
                overwrite_paths,
            } => {
                self.cmd_plan_agent_sync_with_drift(
                    plugin_id,
                    policy,
                    skip_paths,
                    overwrite_paths,
                    tx,
                )
                .await;
            }
            Command::PlanAgentUnsync { plugin_id } => {
                self.cmd_plan_agent_unsync(plugin_id, tx).await;
            }
            Command::ApplyAgentSync { plugin_id, preview } => {
                self.cmd_apply_agent_sync(plugin_id, preview, tx).await;
            }
            Command::RollbackAgentSync {
                plugin_id,
                snapshot: snap_id,
            } => {
                self.cmd_rollback_agent_sync(plugin_id, snap_id, tx).await;
            }
            Command::SetAutostart(enabled) => {
                self.cmd_set_autostart(enabled, tx);
            }
            Command::SetUpdatePrefs(prefs) => {
                self.cmd_set_update_prefs(prefs, tx);
            }
            Command::SetUpdateChannel(channel) => {
                self.cmd_set_update_channel(channel, tx);
            }
            Command::OtaCheck => {
                self.cmd_ota_check(tx);
            }
            Command::OtaDownload(offer) => {
                self.cmd_ota_download(offer, tx);
            }
            Command::OtaRestartAndApply => {
                return self.cmd_ota_restart_and_apply(tx).await;
            }
            Command::SyncFetch => {
                self.cmd_sync_fetch(tx).await;
            }
            Command::SyncPull { apply } => {
                self.cmd_sync_pull(apply, tx).await;
            }
            Command::SyncPush { message } => {
                self.cmd_sync_push(message, tx).await;
            }
            Command::SyncResolve { path, choice } => {
                self.cmd_sync_resolve(path, choice, tx).await;
            }
            Command::SyncUpdateConfig(cfg) => {
                self.cmd_sync_update_config(cfg, tx).await;
            }
            Command::SyncExportSnapshotAsync { include_secrets } => {
                self.cmd_sync_export_snapshot(include_secrets, tx).await;
            }
            Command::SyncImportSnapshotAsync { json } => {
                self.cmd_sync_import_snapshot(json, tx).await;
            }
            Command::SetMcpEnabled(enabled) => {
                self.cmd_set_mcp_enabled(enabled, tx).await;
            }
            Command::SetSkillsEnabled(enabled) => {
                self.cmd_set_skills_enabled(enabled, tx).await;
            }
            Command::SaveMcpSearch(cfg) => {
                self.cmd_save_mcp_search(cfg, tx).await;
            }
            Command::SaveWebSearchPolicy(policy) => {
                self.cmd_save_web_search_policy(policy, tx).await;
            }
            Command::SaveRouterConfig(cfg) => {
                self.cmd_save_router_config(cfg, tx).await;
            }
            Command::UpdateProviderModelsSelection(req) => {
                self.cmd_update_provider_models_selection(req, tx).await;
            }
            Command::SaveModelPolicy(policy) => {
                self.cmd_save_model_policy(policy, tx).await;
            }
            Command::LoadNetworkConfig => {
                self.cmd_load_network_config(tx).await;
            }
            Command::SaveNetworkConfig(cfg) => {
                self.cmd_save_network_config(cfg, tx).await;
            }
            Command::TestNetworkProxy { config, test_url } => {
                self.cmd_test_network_proxy(config, test_url, tx);
            }
            Command::LoadLogFiles => {
                self.cmd_load_log_files(tx);
            }
            Command::LoadLogTail { file, lines } => {
                self.cmd_load_log_tail(file, lines, tx);
            }
            Command::OpenLogsDir => {
                self.cmd_open_logs_dir(tx);
            }
            Command::LoadPluginUi(plugin_id) => {
                self.cmd_load_plugin_ui(plugin_id, tx);
            }
            Command::InvokePluginAction {
                plugin_id,
                action_id,
                payload,
            } => {
                self.cmd_invoke_plugin_action(plugin_id, action_id, payload, tx);
            }
            Command::RecreateWindowsShortcuts => {
                self.cmd_recreate_windows_shortcuts(tx).await;
            }
            Command::CloseForTray => {
                return self.cmd_close_for_tray();
            }
        }
        CommandOutcome::Continue
    }

    async fn handle_sse_event(
        &mut self,
        event: &str,
        tx: &UnboundedSender<Update>,
    ) -> CommandOutcome {
        match classify_sse_event(event) {
            SseAction::Monitor => {
                push_monitor_views(&self.admin, &self.host, &self.managed_nodes, tx).await;
            }
            SseAction::Storage => {
                if let Ok(stats) = self.admin.storage_stats().await {
                    let _ = tx.send(Update::Storage(stats));
                }
            }
            SseAction::Pipeline => {
                if let Ok(pipeline) = self.admin.pipeline().await {
                    let _ = tx.send(Update::Pipeline(pipeline));
                }
            }
            SseAction::Full { refresh_traces } => {
                let update = self.take_snapshot().await.unwrap_or_else(Update::Error);
                if tx.send(update).is_err() {
                    return CommandOutcome::Break;
                }
                push_global_rules(&self.config_dir, tx);
                push_agents_if_probed(
                    self.current_prefs.agents_probed,
                    &self.host,
                    &self.config_dir,
                    &self.data_dir,
                    tx,
                );
                push_runtime_views(&self.admin, &self.host, tx).await;
                if refresh_traces {
                    if let Ok(nodes) = load_managed_nodes(self.data_dir.clone()).await {
                        self.managed_nodes = nodes;
                    }
                    push_traces(&self.admin, &self.managed_nodes, tx).await;
                }
                let _ = push_plugins_local(&self.plugins, false, tx).await;
                if let Some(scope) = AutoResyncScope::for_sse_event(event) {
                    self.trigger_auto_resync(scope, None, tx);
                }
            }
            SseAction::Ignore => {}
        }
        CommandOutcome::Continue
    }
}

pub(super) async fn run(
    mut commands: UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let autostart_cfg = session_autostart_config(&exe);
    let _ = tx.send(Update::Autostart(
        autostart::is_enabled(&autostart_cfg).unwrap_or(false),
    ));

    let daemon_path = if exe
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("zenpie"))
    {
        exe.clone()
    } else {
        exe.with_file_name(format!("zenpie{}", std::env::consts::EXE_SUFFIX))
    };
    let ctl = DaemonCtl::start(&DaemonOptions::new(daemon_path.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let dirs = ctl.dirs().clone();
    #[cfg(windows)]
    {
        let _ = tx.send(Update::InstallInfo(
            crate::win_install::windows_install_info(&dirs),
        ));
    }
    let config_dir = dirs.config.clone();
    let data_dir = dirs.data.clone();
    let cache_dir = dirs.cache.clone();
    let inference_url = ctl.inference_url().to_string();
    let admin = ctl.admin().clone();

    // Phase 0：本地优先瞬时首帧（外网请求数 = 0，11 规范 §4.1 / §4.3）
    let (current_prefs, quarantined) = DesktopPrefs::load(&config_dir);
    let _ = tx.send(Update::DesktopPrefs(current_prefs.clone()));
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
    let matrix = Matrix::new(admin.clone(), Some(host.clone()));
    let plugins = PluginCenter::new(
        admin.clone(),
        Some(host.clone()),
        data_dir.clone(),
        cache_dir.clone(),
    );

    // 首帧立即推送本地总览、已装插件、缓存目录、全局 AGENTS.md、Agent 状态与日志（绝不等待外网；
    // 未显式探测本机 Agent 前严禁扫描 `~/.claude` / `~/.codex` 等外部目录）
    push_global_rules(&config_dir, tx);
    push_agents_if_probed(
        current_prefs.agents_probed,
        &host,
        &config_dir,
        &data_dir,
        tx,
    );
    let managed_nodes = load_managed_nodes(data_dir.clone())
        .await
        .unwrap_or_default();
    let remote_skills_cache = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    if let Ok(s) = snapshot(&admin, &host, &matrix, &managed_nodes, &remote_skills_cache).await {
        let _ = tx.send(s);
    }
    let _ = push_plugins_local(&plugins, false, tx).await;
    push_runtime_views(&admin, &host, tx).await;
    let _ = tx.send(Update::LogFiles(
        load_merged_log_files(&admin, &dirs.logs).await,
    ));

    let updater = DesktopUpdater::for_current_process_dirs(dirs.clone()).ok();
    if let Some(u) = &updater {
        let _ = tx.send(Update::Ota(ota_snapshot(u)));
    }

    let (ota_bg_tx, mut ota_bg_rx) = unbounded_channel::<OtaBgEvent>();

    // Phase 1：冷启动后台延后任务（1.5s 后异步运行 SWR 索引同步与 6h 缓存 OTA 检查，绝不阻塞首帧，§4.3 第 4 条）
    {
        let bg_plugins = plugins.clone();
        let bg_tx = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            spawn_catalog_sync(bg_plugins, bg_tx, false, false);
        });
    }
    if let Some(u) = &updater
        && !DesktopUpdater::auto_disabled()
        && u.prefs().auto_check
    {
        // 只把网络请求放到后台任务，状态迁移与后台替换器句柄一律归唯一权威 `updater` 持有，
        // 避免丢弃临时 `DesktopUpdater` 提前关闭 Windows helper 管道或导致「立即重启更新」失步。
        let (_, bg_cfg, bg_cache) = u.background_check_params();
        let bg_gen = u.channel_generation();
        let bg_dirs = dirs.clone();
        let bg_ota_tx = ota_bg_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let net_cfg = zenpie_x::proxy::load_network_config(&bg_dirs).unwrap_or_default();
            let result = match zenpie_x::ota::http_client_with_network_config(&[], &net_cfg) {
                Ok(bg_client) => {
                    zenpie_x::ota::check_latest_cached(&bg_client, &bg_cfg, &bg_cache, false).await
                }
                Err(e) => Err(e),
            };
            let _ = bg_ota_tx.send(OtaBgEvent::Checked {
                manual: false,
                generation: bg_gen,
                result,
            });
        });
    }

    let auto_sync_enabled = Arc::new(AtomicBool::new(current_prefs.auto_sync_agents));
    let mut state = SessionState {
        autostart_cfg,
        daemon_path,
        dirs,
        config_dir,
        data_dir,
        cache_dir,
        inference_url,
        admin,
        ctl: Some(ctl),
        current_prefs,
        host,
        matrix,
        plugins,
        managed_nodes,
        remote_skills_cache,
        updater,
        ota_bg_tx,
        restarting_for_update: false,
        closing_for_tray: false,
        manual_check_in_flight: false,
        pending_manual_download: false,
        quota_in_flight: Arc::new(AtomicBool::new(false)),
        agent_autosync_lock: Arc::new(tokio::sync::Mutex::new(())),
        auto_sync_enabled,
        auto_sync_epoch: Arc::new(AtomicU64::new(0)),
    };

    let mut stream = None;
    loop {
        if stream.is_none() {
            match state.admin.events().await {
                Ok(s) => {
                    stream = Some(s);
                    let _ = tx.send(Update::SseConnected(true));
                }
                Err(e) => {
                    let _ = tx.send(Update::SseConnected(false));
                    if tx.send(Update::Error(e.to_string())).is_err() {
                        break;
                    }
                    tokio::select! {
                        _ = tx.closed() => break,
                        _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                    }
                }
            }
        }
        let Some(sse) = &mut stream else { continue };
        tokio::select! {
            _ = tx.closed() => break,
            Some(bg) = ota_bg_rx.recv() => {
                state.handle_ota_bg(bg, tx);
            }
            req = commands.recv() => {
                let Some(cmd) = req else { break };
                match state.handle_command(cmd, tx).await {
                    CommandOutcome::Continue => {}
                    CommandOutcome::ResetStream => {
                        stream = None;
                    }
                    CommandOutcome::Break => break,
                }
            }
            ev = sse.next() => match ev {
                Some(Ok(e)) => {
                    if state.handle_sse_event(&e.event, tx).await == CommandOutcome::Break {
                        break;
                    }
                }
                _ => {
                    stream = None;
                    let _ = tx.send(Update::SseConnected(false));
                }
            }
        }
    }

    // 04-cicd-ota.md §5.5.1：用户正常关闭窗口退出时若已有下载就绪的 OTA 更新，
    // 先排空本机 zenpied 释放 Windows 映像锁，再将后台替换器管道交由 OS 在进程退出时唤醒。
    // 隐藏到托盘（`closing_for_tray`）时进程并未退出，严禁提前停止 zenpied 或触发后台替换器。
    if !state.restarting_for_update
        && !state.closing_for_tray
        && let Some(u) = &mut state.updater
        && u.is_ready()
    {
        if let Some(c) = state.ctl.take() {
            let _ = c.stop().await;
        }
        u.keep_armed_until_exit();
    }
    Ok(())
}
