//! 窗口与本机双宿主之间的异步通信。所有网络、OTA、自启和插件调用都在后台运行。
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::{LocalHost, LocalState, Preview};
use zenpie_api::{
    AddPoolKeyRequest, LogEntry, PeerInfo, PipelineConfig, PipelineStatus, PluginState, PoolStatus,
    ProviderQuotaResponse, Status as GatewayStatus, StorageStats, SyncConfigDto,
    SyncResolutionChoice, SyncStatus,
};
use zenpie_client::{AdminClient, InstanceConfig, InstanceManager};
use zenpie_decl::PageLayout;
use zenpie_x::autostart::{self, AutostartConfig};
use zenpie_x::ota::{OtaError, PreparedUpdate, ReleaseOffer, UpdateState};

use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::federation::{DesktopNodeRecord, DesktopNodeStore, TraceRow, trace_row};
use crate::matrix::{Matrix, MatrixRow};
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginCenter, PluginHost, RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::shell::CapabilityPlugin;
use crate::updater::{DesktopUpdater, UpdatePreferences};

#[derive(Debug, Clone)]
pub(crate) struct LiveAgentRow {
    pub(crate) plugin_id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) active: bool,
    pub(crate) last_snapshot: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct LiveOverview {
    pub(crate) status: GatewayStatus,
    pub(crate) active_plugins: usize,
    pub(crate) total_plugins: usize,
    pub(crate) agent_count: usize,
    pub(crate) pool_count: usize,
    pub(crate) key_count: usize,
    pub(crate) healthy_keys: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct OtaSnapshot {
    pub(crate) prefs: UpdatePreferences,
    pub(crate) state: UpdateState,
    pub(crate) topbar_hint: Option<String>,
    pub(crate) auto_disabled: bool,
}

#[derive(Debug)]
pub(crate) enum Command {
    Hub {
        request: Box<crate::hub::Request>,
        reply: crate::hub::Reply,
    },
    SaveMatrix(MatrixRow),
    RefreshAll,
    /// 按需查询所有支持配额的供应商余额与滚动窗口（绝不在 SSE 周期中自动触发）。
    RefreshProviderQuotas,
    /// 后台异步同步远端索引（`force = false` 走 30 分钟 Fresh TTL SWR；`force = true` 为用户手动刷新）。
    SyncPlugins {
        force: bool,
        mark_seen: bool,
    },
    /// 纯本地刷新已装插件与缓存目录（零外网请求）。
    #[allow(dead_code)]
    RefreshPluginsLocal {
        mark_seen: bool,
    },
    /// 保存桌面端 UI 持久化配置（`config/desktop.json`）。
    SaveDesktopPrefs(DesktopPrefs),
    /// 清理可重建缓存（仅清空 `cache/`，保留 `config/`、`data/`、`state/`）。
    ClearCache,
    PreviewUpdate {
        id: String,
        host: PluginHost,
    },
    PreviewInstall {
        id: String,
        source: Option<String>,
        host: PluginHost,
    },
    ConfirmApply {
        dialog: ApprovalDialogModel,
        confirmed_sha256: String,
    },
    Rollback {
        id: String,
        host: PluginHost,
    },
    RemovePlugin {
        id: String,
    },
    SwitchExclusive {
        id: String,
    },
    ProbePeer {
        id: String,
    },
    RemovePeer {
        id: String,
    },
    SetPoolStrategy {
        plugin: String,
        pool: String,
        strategy: String,
    },
    #[allow(dead_code)]
    AddPoolKey {
        plugin: String,
        pool: String,
        label: String,
        secret: String,
    },
    RemovePoolKey {
        plugin: String,
        pool: String,
        key_id: u64,
    },
    SavePipeline(PipelineConfig),
    FlushObserver {
        id: String,
    },
    PlanAgentSync {
        plugin_id: String,
    },
    ApplyAgentSync {
        plugin_id: String,
        preview: Preview,
    },
    RollbackAgentSync {
        plugin_id: String,
        snapshot: String,
    },
    SetAutostart(bool),
    SetUpdatePrefs(UpdatePreferences),
    OtaCheck,
    OtaDownload(ReleaseOffer),
    OtaRestartAndApply,
    SyncFetch,
    SyncPull {
        apply: bool,
    },
    SyncPush,
    SyncResolve {
        path: String,
        choice: SyncResolutionChoice,
    },
    SyncUpdateConfig(SyncConfigDto),
}

#[derive(Debug)]
pub(crate) enum Update {
    Snapshot(Vec<CapabilityPlugin>, Vec<MatrixRow>, Vec<String>),
    Overview(LiveOverview),
    KeyPools(Vec<PoolStatus>),
    Peers(Vec<PeerInfo>),
    Logs(Vec<LogEntry>),
    Traces(Vec<TraceRow>),
    ProviderQuotas(ProviderQuotaResponse),
    ProviderQuotasLoading(bool),
    Pipeline(PipelineStatus),
    Autostart(bool),
    Ota(OtaSnapshot),
    QuitApp,
    Saved(MatrixRow),
    LocalPlugins(LocalPluginsSnapshot),
    RemoteCatalog(RemoteCatalogSnapshot),
    CatalogSyncing(bool),
    Storage(StorageStats),
    Sync(SyncStatus),
    GeneratedSyncKey(String),
    DesktopPrefs(DesktopPrefs),
    Approval(ApprovalDialogModel),
    Agents(Vec<LiveAgentRow>),
    AgentPreview { plugin_id: String, preview: Preview },
    AgentSynced { plugin_id: String, snapshot: String },
    Notice(String),
    Error(String),
}

pub(crate) fn connect() -> (UnboundedSender<Command>, UnboundedReceiver<Update>) {
    let (commands, requests) = unbounded_channel();
    let (events, updates) = unbounded_channel();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|rt| rt.block_on(run(requests, &events)));
        if let Err(message) = result {
            let _ = events.send(Update::Error(message));
        }
    });
    (commands, updates)
}

async fn snapshot(
    admin: &AdminClient,
    host: &LocalHost,
    matrix: &Matrix,
) -> Result<Update, String> {
    let mut caps = Vec::new();
    for plugin in admin.plugins().await.map_err(|e| e.to_string())? {
        if !matches!(plugin.state, PluginState::Active { .. }) {
            continue;
        }
        let Some(ui) = plugin.ui.filter(|ui| ui.nav_slot == "capability") else {
            continue;
        };
        if let Some(slot) = plugin.slots.iter().find(|s| s.cardinality == "exclusive") {
            caps.push(CapabilityPlugin {
                label: ui.label.unwrap_or(plugin.name),
                plugin_id: plugin.id,
                slot: slot.slot.clone(),
                layout: PageLayout::MasterDetail,
            });
        }
    }
    if let Some(id) = host.skills_hub() {
        caps.push(CapabilityPlugin {
            label: "Skills".into(),
            plugin_id: id,
            slot: "skills".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    let agents = host.agent_ids();
    let rows = matrix.rows().await.map_err(|e| e.to_string())?;
    Ok(Update::Snapshot(caps, rows, agents))
}

fn live_agent_rows(host: &LocalHost) -> Vec<LiveAgentRow> {
    let states = host.agent_sync_states();
    host.plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .map(|p| {
            let last_snapshot = states.get(&p.id).map(|s| s.last_snapshot_id.clone());
            LiveAgentRow {
                plugin_id: p.id,
                name: p.name,
                version: p.version,
                active: p.state == LocalState::Active,
                last_snapshot,
            }
        })
        .collect()
}

fn ota_snapshot(updater: &DesktopUpdater) -> OtaSnapshot {
    OtaSnapshot {
        prefs: updater.prefs().clone(),
        state: updater.state().clone(),
        topbar_hint: updater.topbar_hint(),
        auto_disabled: DesktopUpdater::auto_disabled(),
    }
}

/// 「用量与日志」联邦视图最多展示的入口请求数。
const TRACE_ROWS: usize = 60;
/// 其中最多向受管对端节点追查调用链的条数（每条对每个受管节点一次请求）。
const TRACE_LINK_LOOKUPS: usize = 20;

/// 读取桌面端受管节点清单（管理 Key 可能在系统安全存储里，属阻塞调用，放到阻塞线程池）。
async fn load_managed_nodes(data_dir: std::path::PathBuf) -> Vec<DesktopNodeRecord> {
    tokio::task::spawn_blocking(move || {
        DesktopNodeStore::in_data_dir(data_dir)
            .load()
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

/// 本机入口记录 + 受管对端节点上同 `X-Zenpie-Request-Id` 的记录 → 跨节点调用链（08 规范 §6.2）。
async fn federated_traces(admin: &AdminClient, nodes: &[DesktopNodeRecord]) -> Vec<TraceRow> {
    let entries: Vec<_> = admin
        .requests(None, TRACE_ROWS * 2)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.via.is_empty())
        .take(TRACE_ROWS)
        .collect();
    let mut remotes = InstanceManager::new();
    for n in nodes {
        let (Some(url), Some(key)) = (&n.admin_url, &n.admin_key) else {
            continue;
        };
        if let Ok(client) = AdminClient::new(url.clone(), key.clone()) {
            remotes.register_managed(
                InstanceConfig {
                    id: n.id.clone(),
                    name: n.name.clone(),
                    zone: n.zone,
                    env: n.env.clone(),
                    inference_url: n.inference_url.clone(),
                    admin_url: n.admin_url.clone(),
                    is_local: false,
                },
                client,
            );
        }
    }
    let mut lookups = 0;
    let mut rows = Vec::with_capacity(entries.len());
    for e in &entries {
        let forwarded = e
            .hops
            .iter()
            .any(|h| h.target == "peer" && h.status.is_some());
        let linked = if forwarded && !nodes.is_empty() && lookups < TRACE_LINK_LOOKUPS {
            lookups += 1;
            remotes.trace_request(&e.request_id).await
        } else {
            Vec::new()
        };
        rows.push(trace_row(e, &linked));
    }
    rows
}

async fn push_runtime_views(admin: &AdminClient, host: &LocalHost, tx: &UnboundedSender<Update>) {
    let pools = admin.keypools().await.unwrap_or_default();
    let peers = admin.peers().await.unwrap_or_default();
    let logs = admin.logs().await.unwrap_or_default();
    let plugins = admin.plugins().await.unwrap_or_default();
    let local_plugins = host.plugins();
    if let Ok(status) = admin.status().await {
        let active_gw = plugins
            .iter()
            .filter(|p| matches!(p.state, PluginState::Active { .. }))
            .count();
        let active_local = local_plugins
            .iter()
            .filter(|p| p.state == LocalState::Active)
            .count();
        let key_count: usize = pools.iter().map(|p| p.keys.len()).sum();
        let healthy_keys: usize = pools
            .iter()
            .flat_map(|p| &p.keys)
            .filter(|k| k.health == "healthy")
            .count();
        let _ = tx.send(Update::Overview(LiveOverview {
            status,
            active_plugins: active_gw + active_local,
            total_plugins: plugins.len() + local_plugins.len(),
            agent_count: host.agent_ids().len(),
            pool_count: pools.len(),
            key_count,
            healthy_keys,
        }));
    }
    let _ = tx.send(Update::KeyPools(pools));
    let _ = tx.send(Update::Peers(peers));
    let _ = tx.send(Update::Logs(logs));
    if let Ok(pipeline) = admin.pipeline().await {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
    if let Ok(stats) = admin.storage_stats().await {
        let _ = tx.send(Update::Storage(stats));
    }
    if let Ok(sync) = admin.sync_status().await {
        let _ = tx.send(Update::Sync(sync));
    }
}

/// 纯本地推送插件中心双状态槽（严禁发起任何外网请求，11 规范 §4.1 / §4.3）。
async fn push_plugins_local(plugins: &PluginCenter, mark_seen: bool, tx: &UnboundedSender<Update>) {
    if let Ok(local) = plugins.local_snapshot().await {
        let _ = tx.send(Update::LocalPlugins(local));
    }
    if let Ok(remote) = plugins.cached_catalog(mark_seen).await {
        let _ = tx.send(Update::RemoteCatalog(remote));
    }
}

/// 后台异步执行 SWR/强制索引同步，不阻塞主事件循环与本地视图。
fn spawn_catalog_sync(
    plugins: PluginCenter,
    tx: UnboundedSender<Update>,
    force: bool,
    mark_seen: bool,
) {
    let _ = tx.send(Update::CatalogSyncing(true));
    tokio::spawn(async move {
        let res = plugins.sync_catalog(None, force, mark_seen).await;
        match res {
            Ok(remote) => {
                let _ = tx.send(Update::RemoteCatalog(remote));
                if let Ok(local) = plugins.local_snapshot().await {
                    let _ = tx.send(Update::LocalPlugins(local));
                }
            }
            Err(e) => {
                if force {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        let _ = tx.send(Update::CatalogSyncing(false));
    });
}

async fn push_traces(
    admin: &AdminClient,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) {
    let _ = tx.send(Update::Traces(federated_traces(admin, nodes).await));
}

async fn run(
    mut commands: UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let autostart_cfg = AutostartConfig::desktop(exe.clone());
    let _ = tx.send(Update::Autostart(
        autostart::is_enabled(&autostart_cfg).unwrap_or(false),
    ));

    let daemon_path = exe.with_file_name(format!("zenpied{}", std::env::consts::EXE_SUFFIX));
    let ctl = DaemonCtl::start(&DaemonOptions::new(daemon_path))
        .await
        .map_err(|e| e.to_string())?;
    let dirs = ctl.dirs().clone();
    let config_dir = dirs.config.clone();
    let data_dir = dirs.data.clone();
    let cache_dir = dirs.cache.clone();
    let inference_url = ctl.inference_url().to_string();
    let admin = ctl.admin().clone();
    let mut ctl = Some(ctl);

    // Phase 0：本地优先瞬时首帧（外网请求数 = 0，11 规范 §4.1 / §4.3）
    let (loaded_prefs, quarantined) = DesktopPrefs::load(&config_dir);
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
    let matrix = Matrix::new(admin.clone(), Some(host.clone()));
    let plugins = PluginCenter::new(
        admin.clone(),
        Some(host.clone()),
        data_dir.clone(),
        cache_dir,
    );

    // 首帧立即推送本地总览、已装插件、缓存目录、Agent 状态与日志（绝不等待外网）
    let _ = tx.send(Update::Agents(live_agent_rows(&host)));
    if let Ok(s) = snapshot(&admin, &host, &matrix).await {
        let _ = tx.send(s);
    }
    push_plugins_local(&plugins, false, tx).await;
    push_runtime_views(&admin, &host, tx).await;

    let mut managed_nodes = load_managed_nodes(data_dir.clone()).await;

    let mut updater = DesktopUpdater::for_current_process_dirs(dirs.clone()).ok();
    if let Some(u) = &updater {
        let _ = tx.send(Update::Ota(ota_snapshot(u)));
    }

    enum OtaBgEvent {
        Checked(Result<Option<ReleaseOffer>, OtaError>),
        Staged(Result<PreparedUpdate, OtaError>),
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
        let (bg_client, bg_cfg, bg_cache) = u.background_check_params();
        let bg_ota_tx = ota_bg_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let res =
                zenpie_x::ota::check_latest_cached(&bg_client, &bg_cfg, &bg_cache, false).await;
            let _ = bg_ota_tx.send(OtaBgEvent::Checked(res));
        });
    }

    let mut stream = None;
    let mut restarting_for_update = false;
    let quota_in_flight = Arc::new(AtomicBool::new(false));
    loop {
        if stream.is_none() {
            match admin.events().await {
                Ok(s) => stream = Some(s),
                Err(e) => {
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
                if let Some(u) = &mut updater {
                    match bg {
                        OtaBgEvent::Checked(res) => {
                            let _ = u.apply_check_result(res);
                            let _ = tx.send(Update::Ota(ota_snapshot(u)));
                            if u.prefs().auto_download
                                && let UpdateState::Available(offer) = u.state().clone()
                            {
                                match u.begin_background_download(offer.version.clone()) {
                                    Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
                                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                        let bg_ota_tx = ota_bg_tx.clone();
                                        tokio::spawn(async move {
                                            let res = zenpie_x::ota::download_and_stage(
                                                &dl_client,
                                                &dl_cfg,
                                                &offer,
                                                &dl_data,
                                                &dl_target,
                                            )
                                            .await;
                                            let _ = bg_ota_tx.send(OtaBgEvent::Staged(res));
                                        });
                                    }
                                    Err(_) => {
                                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                    }
                                }
                            }
                        }
                        OtaBgEvent::Staged(Ok(prepared)) => {
                            let _ = u.arm_staged(prepared);
                            let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        }
                        OtaBgEvent::Staged(Err(e)) => {
                            u.apply_stage_error(&e);
                            let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        }
                    }
                }
            }
            req = commands.recv() => {
                let Some(cmd) = req else { break };
                match cmd {
                    Command::Hub { request, reply } => {
                        if matches!(*request, crate::hub::Request::SkillsConfirm { .. }) {
                            if let Some(message) = crate::hub::run(*request, &admin, &host, reply).await {
                                if let Ok(update) = snapshot(&admin, &host, &matrix).await {
                                    let _ = tx.send(update);
                                }
                                let _ = tx.send(Update::Notice(message));
                            }
                        } else {
                            let (admin, host, tx) = (admin.clone(), host.clone(), tx.clone());
                            tokio::spawn(async move {
                                if let Some(message) = crate::hub::run(*request, &admin, &host, reply).await {
                                    let _ = tx.send(Update::Notice(message));
                                }
                            });
                        }
                    }
                    Command::SaveMatrix(row) => match matrix.set(row.capability, row.assignment.clone()).await {
                        Ok(_) => { let _ = tx.send(Update::Saved(row)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RefreshAll => {
                        push_runtime_views(&admin, &host, tx).await;
                        managed_nodes = load_managed_nodes(data_dir.clone()).await;
                        push_traces(&admin, &managed_nodes, tx).await;
                        let _ = tx.send(Update::Agents(live_agent_rows(&host)));
                        if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                            let _ = tx.send(s);
                        }
                        push_plugins_local(&plugins, false, tx).await;
                    }
                    Command::RefreshProviderQuotas => {
                        if !quota_in_flight.swap(true, Ordering::AcqRel) {
                            let _ = tx.send(Update::ProviderQuotasLoading(true));
                            let q_admin = admin.clone();
                            let q_tx = tx.clone();
                            let q_guard = Arc::clone(&quota_in_flight);
                            tokio::spawn(async move {
                                match q_admin.provider_quotas().await {
                                    Ok(resp) => {
                                        let _ = q_tx.send(Update::ProviderQuotas(resp));
                                    }
                                    Err(e) => {
                                        let _ = q_tx
                                            .send(Update::Error(format!("查询供应商配额失败：{e}")));
                                    }
                                }
                                let _ = q_tx.send(Update::ProviderQuotasLoading(false));
                                q_guard.store(false, Ordering::Release);
                            });
                        }
                    }
                    Command::SyncPlugins { force, mark_seen } => {
                        spawn_catalog_sync(plugins.clone(), tx.clone(), force, mark_seen);
                    }
                    Command::RefreshPluginsLocal { mark_seen } => {
                        push_plugins_local(&plugins, mark_seen, tx).await;
                    }
                    Command::SaveDesktopPrefs(prefs) => {
                        if let Err(e) = prefs.save(&config_dir) {
                            let _ = tx.send(Update::Error(format!("保存桌面偏好失败：{e}")));
                        }
                    }
                    Command::ClearCache => match admin.clear_cache().await {
                        Ok(res) => {
                            let kib = res.freed_bytes.div_ceil(1024);
                            let _ = tx.send(Update::Notice(format!("已清理缓存，释放 {kib} KiB")));
                            push_runtime_views(&admin, &host, tx).await;
                            push_plugins_local(&plugins, false, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::PreviewUpdate { id, host: h } => match plugins.preview_update(&id, h).await {
                        Ok(dialog) => { let _ = tx.send(Update::Approval(dialog)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::PreviewInstall { id, source, host: h } => match plugins.preview_install(&id, source.as_deref(), h).await {
                        Ok(dialog) => { let _ = tx.send(Update::Approval(dialog)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::ConfirmApply { dialog, confirmed_sha256 } => {
                        match plugins.confirm_and_apply(&dialog, &confirmed_sha256).await {
                            Ok(res) => {
                                let msg = if res.applied {
                                    format!("{} 已更新至 v{}", dialog.plugin_id, dialog.to_version)
                                } else {
                                    format!(
                                        "{} 更新失败已回退至 v{}",
                                        dialog.plugin_id,
                                        res.rolled_back.unwrap_or_default()
                                    )
                                };
                                let _ = tx.send(Update::Notice(msg));
                                push_plugins_local(&plugins, false, tx).await;
                                if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                    let _ = tx.send(s);
                                }
                                push_runtime_views(&admin, &host, tx).await;
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::Rollback { id, host: h } => match plugins.rollback(&id, h).await {
                        Ok(ver) => {
                            let _ = tx.send(Update::Notice(format!("{id} 已回退至 v{ver}")));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RemovePlugin { id } => match admin.remove_plugin(&id).await {
                        Ok(_) => {
                            let _ = tx.send(Update::Notice(format!("已卸载插件 {id}")));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::SwitchExclusive { id } => match admin.activate_exclusive(&id).await {
                        Ok(_) => {
                            let _ = tx.send(Update::Notice(format!("已将 {id} 切换为当前独占槽位激活插件")));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::ProbePeer { id } => match admin.probe_peer(&id).await {
                        Ok(info) => {
                            let _ = tx.send(Update::Notice(format!(
                                "节点 {} 探活完成（{:?}）",
                                info.name, info.health
                            )));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RemovePeer { id } => match admin.remove_peer(&id).await {
                        Ok(_) => {
                            let _ = tx.send(Update::Notice(format!("已移除对等节点 {id}")));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::SetPoolStrategy { plugin, pool, strategy } => {
                        match admin.set_pool_strategy(&plugin, &pool, &strategy).await {
                            Ok(_) => {
                                let _ = tx.send(Update::Notice(format!("{plugin}/{pool} 策略已切为 {strategy}")));
                                push_runtime_views(&admin, &host, tx).await;
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::AddPoolKey { plugin, pool, label, secret } => {
                        let req = AddPoolKeyRequest {
                            label,
                            secret,
                            weight: 1,
                            priority: 0,
                        };
                        match admin.add_pool_key(&plugin, &pool, &req).await {
                            Ok(_) => {
                                let _ = tx.send(Update::Notice(format!("已向 {plugin}/{pool} 添加 Key")));
                                push_runtime_views(&admin, &host, tx).await;
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::RemovePoolKey { plugin, pool, key_id } => {
                        match admin.remove_pool_key(&plugin, &pool, key_id).await {
                            Ok(_) => {
                                let _ = tx.send(Update::Notice(format!("已从 {plugin}/{pool} 移除 Key #{key_id}")));
                                push_runtime_views(&admin, &host, tx).await;
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::SavePipeline(cfg) => {
                        match admin.put_pipeline(&cfg).await {
                            Ok(status) => {
                                let _ = tx.send(Update::Pipeline(status));
                                let _ = tx.send(Update::Notice("请求管线配置已更新".into()));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::FlushObserver { id } => {
                        match admin.flush_observer(&id).await {
                            Ok(res) => {
                                let msg = if res.flushed {
                                    format!("观察者 {id} 刷盘完成（累计送达 {} 条）", res.delivered_events)
                                } else {
                                    format!("观察者 {id} 刷盘失败：{}", res.error.unwrap_or_default())
                                };
                                let _ = tx.send(Update::Notice(msg));
                                if let Ok(p) = admin.pipeline().await {
                                    let _ = tx.send(Update::Pipeline(p));
                                }
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::PlanAgentSync { plugin_id } => {
                        let agent_id = plugin_id
                            .strip_prefix("agent-")
                            .unwrap_or(&plugin_id)
                            .to_string();
                        let mut input = serde_json::json!({
                            "gateway_url": inference_url,
                            "mcp_url": format!("{inference_url}/mcp"),
                        });
                        if host.skills_hub().is_some() {
                            match host.call_skills("list-index", serde_json::json!({"scope": {"agent": agent_id}})).await {
                                Ok(index) => {
                                    input["skills"] = serde_json::Value::Array(index["skills"].as_array().into_iter().flatten()
                                        .filter(|skill| skill["load_mode"] == "static" && skill["files"].as_object().is_some_and(|files| !files.is_empty()))
                                        .cloned().collect());
                                }
                                Err(error) => {
                                    let _ = tx.send(Update::Error(error.to_string()));
                                    continue;
                                }
                            }
                        }
                        match host.plan_sync(&plugin_id, &agent_id, input).await {
                            Ok(preview) => {
                                let _ = tx.send(Update::AgentPreview { plugin_id, preview });
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::ApplyAgentSync { plugin_id, preview } => {
                        let digest = preview.digest.clone();
                        match host.apply(&preview, &digest) {
                            Ok(snap_id) => {
                                let _ = tx.send(Update::AgentSynced {
                                    plugin_id: plugin_id.clone(),
                                    snapshot: snap_id,
                                });
                                let _ = tx.send(Update::Notice(format!("{plugin_id} 配置已原子落盘")));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::RollbackAgentSync { plugin_id, snapshot: snap_id } => {
                        match host.rollback(&snap_id) {
                            Ok(()) => {
                                let _ = tx.send(Update::Notice(format!("{plugin_id} 已一键回滚至快照 {snap_id}")));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::SetAutostart(enabled) => {
                        let res = if enabled {
                            autostart::enable(&autostart_cfg).map(|_| ())
                        } else {
                            autostart::disable(&autostart_cfg)
                        };
                        match res {
                            Ok(()) => {
                                let _ = tx.send(Update::Autostart(enabled));
                                let _ = tx.send(Update::Notice(if enabled {
                                    "已开启登录自启".into()
                                } else {
                                    "已关闭登录自启".into()
                                }));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::SetUpdatePrefs(prefs) => {
                        if let Some(u) = &mut updater {
                            match u.set_prefs(prefs) {
                                Ok(()) => {
                                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                    let _ = tx.send(Update::Notice("更新偏好已保存".into()));
                                }
                                Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                            }
                        }
                    }
                    Command::OtaCheck => {
                        if let Some(u) = &mut updater {
                            let _ = u.check_cached(true).await;
                            let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        }
                    }
                    Command::OtaDownload(offer) => {
                        if let Some(u) = &mut updater {
                            let res = u.download_and_arm(offer).await.map(|_| ());
                            let _ = tx.send(Update::Ota(ota_snapshot(u)));
                            if let Err(e) = res {
                                let _ = tx.send(Update::Error(e.to_string()));
                            }
                        }
                    }
                    Command::OtaRestartAndApply => {
                        if let Some(u) = &mut updater {
                            if !u.is_ready() {
                                let _ = tx.send(Update::Error("尚未下载就绪，无法重启更新".into()));
                                continue;
                            }
                            match u.restart_to_apply(ctl.take()).await {
                                Ok(armed) => {
                                    armed.keep_until_exit();
                                    restarting_for_update = true;
                                    let _ = tx.send(Update::QuitApp);
                                    break;
                                }
                                Err(e) => {
                                    let _ = tx.send(Update::Error(e.to_string()));
                                }
                            }
                        }
                    }
                    Command::SyncFetch => match admin.sync_fetch().await {
                        Ok(st) => {
                            let msg = format!(
                                "远端检查完成：待拉取 {} 项，待推送 {} 项，冲突 {} 项",
                                st.remote_ahead.len(),
                                st.local_ahead.len(),
                                st.conflicts.len()
                            );
                            let _ = tx.send(Update::Sync(st));
                            let _ = tx.send(Update::Notice(msg));
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    },
                    Command::SyncPull { apply } => match admin.sync_pull(apply).await {
                        Ok(res) => {
                            let msg = if !res.conflicts.is_empty() {
                                format!(
                                    "拉取已暂停：发现 {} 项并发冲突，请逐项裁决",
                                    res.conflicts.len()
                                )
                            } else if res.applied {
                                format!("已应用 {} 项远端配置变更", res.applied_files.len())
                            } else {
                                format!("预览：远端有 {} 项待拉取变更", res.remote_ahead.len())
                            };
                            let _ = tx.send(Update::Notice(msg));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    },
                    Command::SyncPush => match admin.sync_push(None).await {
                        Ok(res) => {
                            let msg = if !res.conflicts.is_empty() {
                                format!(
                                    "推送已暂停：发现 {} 项并发冲突，请逐项裁决",
                                    res.conflicts.len()
                                )
                            } else if res.pushed {
                                format!("已推送 {} 项本地配置变更", res.pushed_files.len())
                            } else {
                                "本地与远端已同步，无需推送".into()
                            };
                            let _ = tx.send(Update::Notice(msg));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    },
                    Command::SyncResolve { path, choice } => {
                        match admin.sync_resolve(&path, choice).await {
                            Ok(st) => {
                                let _ = tx.send(Update::Sync(st));
                                let _ = tx.send(Update::Notice(format!("已裁决冲突：{path}")));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e.to_string()));
                            }
                        }
                    }
                    Command::SyncUpdateConfig(cfg) => match admin.put_sync_config(&cfg).await {
                        Ok(resp) => {
                            if let Some(phrase) = resp.generated_sync_key {
                                let _ = tx.send(Update::GeneratedSyncKey(phrase));
                            }
                            let _ = tx.send(Update::Notice("跨设备同步配置已保存".into()));
                            if let Ok(st) = admin.sync_status().await {
                                let _ = tx.send(Update::Sync(st));
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    },
                }
            }
            ev = sse.next() => match ev {
                Some(Ok(e)) if matches!(
                    e.event.as_str(),
                    "hello"
                        | "resync"
                        | "config.changed"
                        | "keypool.changed"
                        | "plugin.settings_changed"
                        | "plugin.state_changed"
                        | "plugin.catalog_updated"
                        | "plugin.index_refreshed"
                        | "plugin.updates_checked"
                        | "plugin.updated"
                        | "plugin.rolled_back"
                        | "plugin.removed"
                        | "pipeline.updated"
                        | "observer.health_changed"
                        | "sync.status_changed"
                ) => {
                    // SSE 回调严禁发起外网索引拉取，彻底根除回流请求风暴（11 规范 §4.3 第 3 条）
                    let update = snapshot(&admin, &host, &matrix).await.unwrap_or_else(Update::Error);
                    if tx.send(update).is_err() { break; }
                    let _ = tx.send(Update::Agents(live_agent_rows(&host)));
                    push_runtime_views(&admin, &host, tx).await;
                    if e.event == "hello" {
                        push_traces(&admin, &managed_nodes, tx).await;
                    }
                    push_plugins_local(&plugins, false, tx).await;
                }
                Some(Ok(_)) => (),
                _ => { stream = None; }
            }
        }
    }

    // 04-cicd-ota.md §5.5.1：用户正常关闭窗口退出时若已有下载就绪的 OTA 更新，
    // 先排空本机 zenpied 释放 Windows 映像锁，再将后台替换器管道交由 OS 在进程退出时唤醒。
    if !restarting_for_update
        && let Some(u) = &mut updater
        && u.is_ready()
    {
        if let Some(c) = ctl.take() {
            let _ = c.stop().await;
        }
        u.keep_armed_until_exit();
    }
    Ok(())
}
