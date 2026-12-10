//! 窗口与本机双宿主之间的异步通信。所有网络、OTA、自启和插件调用都在后台运行。
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::{LocalHost, LocalState, Preview};
use zenpie_api::{
    AddPeerRequest, InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpConfigDto,
    McpServerInfo, McpServerTestResult, ModelPolicyDto, ModelProviderOrigin, NetworkConfigDto,
    NetworkTestRequest, NetworkTestResultDto, NewKeyRequest, PeerInfo, PipelineConfig,
    PipelineStatus, PluginState, PluginUiDescribe, PoolStatus, ProtocolConfig, ProtocolStatus,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderModelFetchStatus, ProviderModelLimit,
    ProviderModelsResponse, ProviderQuotaResponse, RefreshProviderModelsRequest, RouterConfigDto,
    SearchConfigDto, SkillsConfigDto, Status as GatewayStatus, StatusView, StorageStats,
    SyncConfigDto, SyncGatewaySnapshot, SyncResolutionChoice, SyncStatus, UpdateMcpConfigRequest,
    UpdatePeerRequest, UpdateProviderModelsSelectionRequest, ZoneProfile,
};
use zenpie_client::{AdminClient, InstanceConfig, InstanceManager};
use zenpie_decl::PageLayout;
use zenpie_x::ota::{OtaError, PreparedUpdate, ReleaseOffer, UpdateState};

use crate::agent_sync::{
    AgentKeyStore, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use crate::autostart::{self, EnableOutcome};
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::federation::{DesktopNodeRecord, DesktopNodeStore, TraceRow, trace_row};
use crate::matrix::{Capability, Matrix, MatrixError, MatrixRow};
use crate::plugins::{
    ApprovalDialogModel, BatchUpdateOutcome, LocalPluginsSnapshot, PluginCenter,
    PluginDrawerRequest, PluginDrawerResponse, PluginHost, RemoteCatalogSnapshot,
    dialog_allows_safe_auto_update, is_safe_batch_update_candidate,
};
use crate::prefs::DesktopPrefs;
use crate::shell::CapabilityPlugin;
use crate::updater::{DesktopUpdater, UpdatePreferences};
use crate::win_install::InstallInfo;

#[derive(Debug, Clone)]
pub(crate) struct LiveAgentRow {
    pub(crate) plugin_id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) active: bool,
    pub(crate) detected: bool,
    #[allow(dead_code)]
    pub(crate) binary_path: Option<String>,
    pub(crate) last_snapshot: Option<String>,
    pub(crate) rules_support: AgentRulesSupport,
    pub(crate) private_state: AgentPrivateState,
    pub(crate) policy: AgentSyncPolicy,
}

#[derive(Debug, Clone)]
pub(crate) struct IssuedKeyBanner {
    pub(crate) kind: String,
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) secret: String,
}

/// 写往 Zed 平台钥匙串的凭据同步载荷（自定义 `Debug` 避免明文密钥进入任何日志）。
#[derive(Clone)]
pub(crate) struct ZedCredentialUpdate {
    pub(crate) api_url: String,
    pub(crate) api_key: Option<String>,
}

impl std::fmt::Debug for ZedCredentialUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZedCredentialUpdate")
            .field("api_url", &self.api_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LiveOverview {
    pub(crate) status: GatewayStatus,
    pub(crate) active_plugins: usize,
    pub(crate) total_plugins: usize,
    #[allow(dead_code)]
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
    /// 批量更新同能力下的多条分配（例如 Skills 一键应用默认配置）。
    SaveMatrixBatch(Vec<MatrixRow>),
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
    /// 批量更新所有未锁定、无权限扩张且未升格 `rust-dylib` 的安全插件补丁（ADR-0013）。
    ApplySafePluginUpdates,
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
        host: PluginHost,
    },
    SetPluginEnabled {
        id: String,
        host: PluginHost,
        enabled: bool,
    },
    SwitchExclusive {
        id: String,
        slot: String,
        host: PluginHost,
    },
    SetPluginPinned {
        id: String,
        host: PluginHost,
        pinned: bool,
    },
    /// 显式将 `LocalOnly` 插件（如 `dev_dir` / `local_archive`）切换回同仓库的已启用订阅源以启用更新检测（ADR-0013）。
    SwitchPluginToRegistrySource {
        id: String,
        host: PluginHost,
    },
    ReloadPlugin {
        id: String,
        host: PluginHost,
    },
    ConfirmPlugin {
        id: String,
        host: PluginHost,
        expected_sha256: String,
    },
    PluginAction {
        request: Box<PluginDrawerRequest>,
        reply: tokio::sync::oneshot::Sender<Result<PluginDrawerResponse, String>>,
    },
    ProbePeer {
        id: String,
    },
    AddPeer(AddPeerRequest),
    UpdatePeer {
        id: String,
        req: UpdatePeerRequest,
    },
    RemovePeer {
        id: String,
    },
    CreateApiKey(NewKeyRequest),
    RemoveApiKey {
        id: String,
    },
    CreateAdminKey {
        label: String,
    },
    RemoveAdminKey {
        id: String,
    },
    AddZoneProfile(ZoneProfile),
    UpdateZoneProfile(ZoneProfile),
    RemoveZoneProfile {
        id: String,
    },
    RestartDaemon,
    ShutdownDaemon,
    SetPoolStrategy {
        plugin: String,
        pool: String,
        strategy: String,
    },
    RemovePoolKey {
        plugin: String,
        pool: String,
        key_id: u64,
    },
    /// 手动向上游拉取供应商最新模型目录（支持单个或全部供应商，默认仅增量同步新模型到路由）。
    RefreshProviderModels {
        plugin_id: Option<String>,
        provider_id: Option<String>,
        sync_routes: bool,
    },
    /// 测试指定远程 MCP 服务的连通性与工具数。
    TestMcpServer {
        id: String,
    },
    /// 删除一个远程 MCP 服务及其独占凭据池。
    DeleteMcpServer {
        id: String,
    },
    /// 保存 `mcp-hub` 联网搜索源配置。
    SaveMcpSearchSources {
        plugin_id: String,
        sources: Vec<crate::hub::SearchSourceDraft>,
    },
    /// 保存 `router-core` 路由表、默认路由与逻辑别名。
    SaveRouterSettings(serde_json::Value),
    SavePipeline(PipelineConfig),
    SaveProtocol(ProtocolConfig),
    FlushObserver {
        id: String,
    },
    SaveGlobalRules {
        content: String,
    },
    SaveAgentSyncPolicy {
        plugin_id: String,
        policy: AgentSyncPolicy,
    },
    PlanAgentSync {
        plugin_id: String,
        policy: AgentSyncPolicy,
    },
    PlanAgentUnsync {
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
    /// 重新探测本机已安装的 AI 工具二进制并刷新列表。
    RedetectAgents,
    SetAutostart(bool),
    SetUpdatePrefs(UpdatePreferences),
    OtaCheck,
    OtaDownload(ReleaseOffer),
    OtaRestartAndApply,
    SyncFetch,
    SyncPull {
        apply: bool,
    },
    SyncPush {
        message: Option<String>,
    },
    SyncResolve {
        path: String,
        choice: SyncResolutionChoice,
    },
    SyncUpdateConfig(SyncConfigDto),
    SyncExportSnapshot {
        include_secrets: bool,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
    SyncImportSnapshot {
        json: String,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
    /// Enable or disable the built-in MCP Hub (`PUT /api/v1/mcp/config`).
    #[allow(dead_code)]
    SetMcpEnabled(bool),
    /// Enable or disable the built-in Skills Hub (`PUT /api/v1/skills/config` + `LocalHost`).
    #[allow(dead_code)]
    SetSkillsEnabled(bool),
    /// Save built-in WebSearch/Fetch source configuration (`PUT /api/v1/mcp/search`).
    #[allow(dead_code)]
    SaveMcpSearch(SearchConfigDto),
    /// Save built-in Router configuration (`PUT /api/v1/router`).
    #[allow(dead_code)]
    SaveRouterConfig(RouterConfigDto),
    /// Update per-provider enabled/disabled model selection (`PUT /api/v1/providers/models/selection`).
    #[allow(dead_code)]
    UpdateProviderModelsSelection(UpdateProviderModelsSelectionRequest),
    /// Save global and per-agent context cap & reasoning effort policy (`PUT /api/v1/models/policy`).
    #[allow(dead_code)]
    SaveModelPolicy(ModelPolicyDto),
    /// Reload live network/proxy configuration and effective proxy summary (`GET /api/v1/network`).
    LoadNetworkConfig,
    /// Save network/proxy configuration (`PUT /api/v1/network`) and refresh Desktop OTA HTTP client.
    #[allow(dead_code)]
    SaveNetworkConfig(NetworkConfigDto),
    /// Probe connectivity through the provided or saved proxy config (`POST /api/v1/network/test`).
    #[allow(dead_code)]
    TestNetworkProxy {
        config: Option<NetworkConfigDto>,
        test_url: Option<String>,
    },
    /// List persistent diagnostic log files merged from gateway & local desktop logs directory.
    LoadLogFiles,
    /// Read the last `lines` lines of a persistent log file.
    LoadLogTail {
        file: String,
        lines: usize,
    },
    /// Open `~/.zenpie/logs/` in the OS file explorer.
    #[allow(dead_code)]
    OpenLogsDir,
    /// Load a third-party plugin's `zenpie-decl 1.1` describe + render-view payloads.
    LoadPluginUi(String),
    /// Invoke a declared `zenpie-decl 1.1` action on a gateway or local plugin.
    #[allow(dead_code)]
    InvokePluginAction {
        plugin_id: String,
        action_id: String,
        payload: serde_json::Value,
    },
    /// Recreate Windows Desktop & Start Menu shortcuts pointing to `~/.zenpie/bin/zenpie-desktop.exe`.
    #[allow(dead_code)]
    RecreateWindowsShortcuts,
    /// Gracefully tear down the main-window session worker when closing to system tray:
    /// leaves local `zenpied` running untouched and cancels any armed exit-only OTA helper
    /// so it does not trigger while the process stays resident in the tray.
    CloseForTray,
}

#[derive(Debug)]
pub(crate) enum Update {
    Snapshot(Vec<CapabilityPlugin>, Vec<MatrixRow>, Vec<String>),
    Overview(LiveOverview),
    KeyPools(Vec<PoolStatus>),
    Providers(Vec<ProviderDescriptorInfo>),
    ProviderCapabilities(Vec<ProviderCapabilityInfo>),
    ProviderModels(ProviderModelsResponse),
    ProviderModelsRefreshing(bool),
    McpServers(Vec<McpServerInfo>),
    McpSettings(serde_json::Value),
    McpConfig(McpConfigDto),
    McpSearch(SearchConfigDto),
    McpServerTested(McpServerTestResult),
    RouterSettings(serde_json::Value),
    RouterConfig(RouterConfigDto),
    ProviderStdSettings(serde_json::Value),
    ModelPolicy(ModelPolicyDto),
    DetailedModels(Vec<InferenceModelItem>),
    NetworkConfig(NetworkConfigDto),
    NetworkTesting(bool),
    NetworkTestResult(Result<NetworkTestResultDto, String>),
    LogFiles(Vec<LogFileInfo>),
    LogTailLoading(bool),
    LogTail {
        file: String,
        content: String,
    },
    PluginUiLoading {
        plugin_id: String,
        loading: bool,
    },
    PluginUiLoaded {
        plugin_id: String,
        describe: Option<PluginUiDescribe>,
        status_view: Option<StatusView>,
        error: Option<String>,
    },
    InstallInfo(InstallInfo),
    Peers(Vec<PeerInfo>),
    ApiKeys(Vec<KeySummary>),
    AdminKeys(Vec<KeySummary>),
    ZoneProfiles(Vec<ZoneProfile>),
    IssuedKey(IssuedKeyBanner),
    Logs(Vec<LogEntry>),
    Traces(Vec<TraceRow>),
    ProviderQuotas(ProviderQuotaResponse),
    ProviderQuotasLoading(bool),
    Pipeline(PipelineStatus),
    Protocol(ProtocolStatus),
    Autostart(bool),
    Ota(OtaSnapshot),
    QuitApp,
    Saved(MatrixRow),
    SavedBatch(Vec<MatrixRow>),
    LocalPlugins(LocalPluginsSnapshot),
    RemoteCatalog(RemoteCatalogSnapshot),
    CatalogSyncing(bool),
    Storage(StorageStats),
    Sync(SyncStatus),
    GeneratedSyncKey(String),
    DesktopPrefs(DesktopPrefs),
    Approval(ApprovalDialogModel),
    Agents(Vec<LiveAgentRow>),
    GlobalRules(GlobalRulesSnapshot),
    AgentPreview {
        plugin_id: String,
        preview: Preview,
    },
    AgentSynced {
        plugin_id: String,
        snapshot: String,
    },
    /// 同步或清理 Zed 系统钥匙串里的 `ZenPie` API Key（供 Zed Agent 面板认证并显示模型）。
    ZedCredentials(ZedCredentialUpdate),
    /// 后端 SSE 实时事件流连接状态变化（`true` = 已建立实时推送，`false` = 断开/自动重连中）。
    SseConnected(bool),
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
        // Promptly return freed session/LocalHost/Tokio allocations to the OS on thread teardown.
        crate::tray_memory::collect_allocator_memory();
    });
    (commands, updates)
}

const BUILTIN_MCP_HUB_ID: &str = "mcp-hub";
const EFFORT_ORDER: &[&str] = &[
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

fn normalize_effort_list(efforts: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::new();
    for raw in efforts {
        let lower = raw.trim().to_ascii_lowercase();
        if !lower.is_empty() && seen.insert(lower.clone()) {
            normalized.push(lower);
        }
    }
    normalized.sort_by_key(|e| {
        EFFORT_ORDER
            .iter()
            .position(|&known| known == e)
            .unwrap_or(EFFORT_ORDER.len())
    });
    normalized
}

fn peer_display_pairs(peers: &[PeerInfo]) -> Vec<(String, String)> {
    peers
        .iter()
        .map(|p| {
            let name = if p.name.is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            };
            (p.id.clone(), name)
        })
        .collect()
}

async fn save_builtin_mcp_assignments(
    admin: &AdminClient,
    assignments: &[zenpie_decl::Assignment],
) -> Result<(), String> {
    let current = admin
        .settings(BUILTIN_MCP_HUB_ID, crate::matrix::MODULE)
        .await
        .map_err(|e| e.to_string())?;
    let peers = peer_display_pairs(&admin.peers().await.unwrap_or_default());
    let known =
        crate::matrix::rows_with_peers(Capability::Mcp, BUILTIN_MCP_HUB_ID, &current, &peers);
    let mut next = current;
    for assignment in assignments {
        if !known.iter().any(|r| r.assignment.id == assignment.id) {
            return Err(format!("条目 {} 不存在", assignment.id));
        }
        next = crate::matrix::upsert(&next, assignment);
    }
    let updated = zenpie_decl::assignments_of(&next);
    admin
        .put_mcp_config(&UpdateMcpConfigRequest {
            enabled: None,
            assignments: Some(updated),
            search: None,
        })
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn active_mcp_plugin_id(plugins: &[zenpie_api::PluginInfo]) -> Option<String> {
    plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "mcp")
        })
        .map(|p| p.id.clone())
}

fn effective_skills_enabled(gateway_skills_enabled: bool, host: &LocalHost) -> bool {
    host.skills_enabled() || (!host.has_installed_skills_plugin() && gateway_skills_enabled)
}

async fn snapshot(
    admin: &AdminClient,
    host: &LocalHost,
    matrix: &Matrix,
) -> Result<Update, String> {
    let status = admin.status().await.ok();
    let mcp_enabled = status.as_ref().is_some_and(|s| s.mcp_enabled);
    let skills_enabled =
        effective_skills_enabled(status.as_ref().is_some_and(|s| s.skills_enabled), host);
    let gw_plugins = admin.plugins().await.map_err(|e| e.to_string())?;
    let active_mcp_id = active_mcp_plugin_id(&gw_plugins);
    let mut caps = Vec::new();
    for plugin in &gw_plugins {
        if !matches!(plugin.state, PluginState::Active { .. }) {
            continue;
        }
        let Some(ui) = plugin.ui.as_ref().filter(|ui| ui.nav_slot == "capability") else {
            continue;
        };
        if let Some(slot) = plugin.slots.iter().find(|s| s.cardinality == "exclusive") {
            caps.push(CapabilityPlugin {
                label: ui.label.clone().unwrap_or_else(|| plugin.name.clone()),
                plugin_id: plugin.id.clone(),
                slot: slot.slot.clone(),
                layout: PageLayout::MasterDetail,
            });
        }
    }
    if mcp_enabled && !caps.iter().any(|c| c.slot == "mcp") {
        caps.push(CapabilityPlugin {
            label: "MCP 工具".into(),
            plugin_id: active_mcp_id
                .clone()
                .unwrap_or_else(|| BUILTIN_MCP_HUB_ID.into()),
            slot: "mcp".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    if skills_enabled {
        let id = host
            .active_skills_plugin()
            .or_else(|| host.skills_hub())
            .unwrap_or_else(|| zenpie_agent::BUILTIN_SKILLS_HUB_ID.to_string());
        caps.push(CapabilityPlugin {
            label: "技能库".into(),
            plugin_id: id,
            slot: "skills".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    let agents = host.detected_agent_ids();
    let mut rows = matrix.rows().await.map_err(|e| e.to_string())?;
    if mcp_enabled && !rows.iter().any(|r| r.capability == Capability::Mcp) {
        let mcp_id = active_mcp_id.as_deref().unwrap_or(BUILTIN_MCP_HUB_ID);
        let settings = admin
            .settings(mcp_id, crate::matrix::MODULE)
            .await
            .unwrap_or_else(|_| serde_json::json!({}));
        let peers = peer_display_pairs(&admin.peers().await.unwrap_or_default());
        rows.extend(crate::matrix::rows_with_peers(
            Capability::Mcp,
            mcp_id,
            &settings,
            &peers,
        ));
    }
    if !skills_enabled {
        rows.retain(|r| r.capability != Capability::Skills);
    }
    Ok(Update::Snapshot(caps, rows, agents))
}

/// Synthesize detailed `/v1/models`-equivalent model items locally when no unrestricted cached
/// inference API key is available yet, honoring enabled filters, provider attribution,
/// `{provider_id}/{model_id}` collision disambiguation, reasoning efforts, and global context cap.
fn synthesize_detailed_models(
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
) -> Vec<InferenceModelItem> {
    type PmRef<'a> = (
        &'a zenpie_api::ProviderModelsEntry,
        &'a str,
        &'a zenpie_api::ProviderModelItem,
    );
    let mut pm_by_provider_model: BTreeMap<(&str, &str), PmRef<'_>> = BTreeMap::new();
    let mut pm_by_bare: BTreeMap<&str, Vec<PmRef<'_>>> = BTreeMap::new();
    let mut enabled_provider_count: BTreeMap<&str, usize> = BTreeMap::new();
    let has_catalog = !provider_models.providers.is_empty();

    for entry in &provider_models.providers {
        if entry.status == ProviderModelFetchStatus::Unconfigured
            || (entry.status != ProviderModelFetchStatus::Ok && entry.models.is_empty())
        {
            continue;
        }
        let lbl = if entry.label.trim().is_empty() {
            entry.provider_id.as_str()
        } else {
            entry.label.as_str()
        };
        for item in &entry.models {
            if !item.enabled
                || item.id.trim().is_empty()
                || crate::agent_sync::provider_item_is_pure_passthrough(entry, item)
            {
                continue;
            }
            let mid = item.id.as_str();
            *enabled_provider_count.entry(mid).or_insert(0) += 1;
            pm_by_provider_model.insert((entry.provider_id.as_str(), mid), (entry, lbl, item));
            pm_by_bare.entry(mid).or_default().push((entry, lbl, item));
        }
    }

    let mut route_candidates: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
    if let Some(routes) = router_settings
        .get("routes")
        .and_then(serde_json::Value::as_array)
    {
        for r in routes {
            let Some(name) = r
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
            else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let cands: Vec<(String, String, String)> = r
                .get("candidates")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let prov = c
                        .get("provider")
                        .and_then(serde_json::Value::as_str)?
                        .trim();
                    if prov.is_empty() {
                        return None;
                    }
                    let plugin = c
                        .get("plugin")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    let up_model = c
                        .get("model")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    Some((plugin.to_string(), prov.to_string(), up_model.to_string()))
                })
                .collect();
            if !cands.is_empty() {
                route_candidates.insert(name.to_string(), cands);
            }
        }
    }

    let cap_limit = |lim: Option<&ProviderModelLimit>| -> Option<ProviderModelLimit> {
        let lim = lim?;
        let context = model_policy.cap_context(None, lim.context);
        if context.is_none() && lim.output.is_none() {
            None
        } else {
            Some(ProviderModelLimit {
                context,
                output: lim.output,
            })
        }
    };

    let (_, ordered_ids) =
        crate::agent_sync::available_agent_models(router_settings, provider_models);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();

    for id in ordered_ids {
        let id = id.trim().to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mut providers = Vec::new();
        let mut protocols = Vec::new();
        let mut efforts = Vec::new();
        let mut default_effort: Option<String> = None;
        let mut limit: Option<ProviderModelLimit> = None;
        let mut push_protos = |entry: &zenpie_api::ProviderModelsEntry,
                               item: &zenpie_api::ProviderModelItem| {
            for proto in crate::agent_sync::provider_item_effective_protocols(entry, item) {
                if !protocols.contains(&proto) {
                    protocols.push(proto);
                }
            }
        };

        if let Some((prefix, rest)) = id.split_once('/')
            && let Some((pm_entry, lbl, item)) = pm_by_provider_model.get(&(prefix, rest))
        {
            providers.push(ModelProviderOrigin {
                plugin: pm_entry.plugin_id.clone(),
                provider: pm_entry.provider_id.clone(),
                label: (*lbl).to_string(),
            });
            push_protos(pm_entry, item);
            efforts.extend(item.reasoning_efforts.iter().cloned());
            default_effort = item.default_reasoning_effort.clone();
            limit = cap_limit(item.limit.as_ref());
        } else if let Some(cands) = route_candidates.get(&id) {
            for (plugin, prov, up_model) in cands {
                if let Some((pm_entry, lbl, item)) =
                    pm_by_provider_model.get(&(prov.as_str(), up_model.as_str()))
                {
                    let origin = ModelProviderOrigin {
                        plugin: if plugin.is_empty() {
                            pm_entry.plugin_id.clone()
                        } else {
                            plugin.clone()
                        },
                        provider: pm_entry.provider_id.clone(),
                        label: (*lbl).to_string(),
                    };
                    if !providers.contains(&origin) {
                        providers.push(origin);
                    }
                    push_protos(pm_entry, item);
                    if limit.is_none() {
                        limit = cap_limit(item.limit.as_ref());
                    }
                    efforts.extend(item.reasoning_efforts.iter().cloned());
                    if default_effort.is_none() {
                        default_effort = item.default_reasoning_effort.clone();
                    }
                } else if !has_catalog {
                    let origin = ModelProviderOrigin {
                        plugin: plugin.clone(),
                        provider: prov.clone(),
                        label: prov.clone(),
                    };
                    if !providers.contains(&origin) {
                        providers.push(origin);
                    }
                }
            }
            if has_catalog && providers.is_empty() {
                continue;
            }
        } else if let Some(matches) = pm_by_bare.get(id.as_str()) {
            for (pm_entry, lbl, item) in matches {
                let origin = ModelProviderOrigin {
                    plugin: pm_entry.plugin_id.clone(),
                    provider: pm_entry.provider_id.clone(),
                    label: (*lbl).to_string(),
                };
                if !providers.contains(&origin) {
                    providers.push(origin);
                }
                push_protos(pm_entry, item);
                if limit.is_none() {
                    limit = cap_limit(item.limit.as_ref());
                }
                efforts.extend(item.reasoning_efforts.iter().cloned());
                if default_effort.is_none() {
                    default_effort = item.default_reasoning_effort.clone();
                }
            }
        }

        let owned_by = if providers.len() == 1 {
            if !providers[0].label.is_empty() {
                providers[0].label.clone()
            } else {
                providers[0].provider.clone()
            }
        } else {
            "zenpie".to_string()
        };

        out.push(InferenceModelItem {
            id,
            owned_by,
            zone: None,
            env: None,
            translated: false,
            protocols,
            providers,
            reasoning_efforts: normalize_effort_list(&efforts),
            default_reasoning_effort: default_effort,
            limit,
        });
    }

    // Disambiguate colliding enabled models exposed by 2+ providers (`{provider_id}/{model_id}`).
    for entry in &provider_models.providers {
        if entry.status == ProviderModelFetchStatus::Unconfigured
            || (entry.status != ProviderModelFetchStatus::Ok && entry.models.is_empty())
        {
            continue;
        }
        let lbl = if entry.label.trim().is_empty() {
            entry.provider_id.clone()
        } else {
            entry.label.clone()
        };
        for item in &entry.models {
            if !item.enabled
                || item.id.trim().is_empty()
                || crate::agent_sync::provider_item_is_pure_passthrough(entry, item)
            {
                continue;
            }
            if enabled_provider_count
                .get(item.id.as_str())
                .copied()
                .unwrap_or(0)
                < 2
            {
                continue;
            }
            let qualified = format!("{}/{}", entry.provider_id, item.id);
            if !seen.insert(qualified.clone()) {
                continue;
            }
            out.push(InferenceModelItem {
                id: qualified,
                owned_by: lbl.clone(),
                zone: None,
                env: None,
                translated: false,
                protocols: crate::agent_sync::provider_item_effective_protocols(entry, item),
                providers: vec![ModelProviderOrigin {
                    plugin: entry.plugin_id.clone(),
                    provider: entry.provider_id.clone(),
                    label: lbl.clone(),
                }],
                reasoning_efforts: normalize_effort_list(&item.reasoning_efforts),
                default_reasoning_effort: item.default_reasoning_effort.clone(),
                limit: cap_limit(item.limit.as_ref()),
            });
        }
    }

    out
}

/// Fetch live `/v1/models` detailed metadata using an existing cached unrestricted API key when
/// available (without minting new keys), falling back to local synthesis from gateway snapshots.
#[allow(clippy::too_many_arguments)]
async fn fetch_detailed_models(
    admin: &AdminClient,
    host: &LocalHost,
    data_dir: &Path,
    inference_url: &str,
    api_keys: &[KeySummary],
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
) -> Vec<InferenceModelItem> {
    let mut candidate_agents = vec!["desktop".to_string()];
    for id in host.agent_ids() {
        if !candidate_agents.contains(&id) {
            candidate_agents.push(id);
        }
    }
    let store = AgentKeyStore::in_data_dir(data_dir);
    let keys_snapshot = api_keys.to_vec();
    let per_agent_caps = model_policy.per_agent_max_context_tokens.clone();
    let cached_secret = tokio::task::spawn_blocking(move || {
        for agent_id in candidate_agents {
            if per_agent_caps.contains_key(&agent_id) {
                // Skip keys that carry an agent-specific context cap so global catalog isn't narrowed.
                continue;
            }
            if let Ok(Some((key_id, secret))) = store.get(&agent_id)
                && keys_snapshot.iter().any(|k| {
                    k.id == key_id
                        && k.allowed_zones.is_empty()
                        && k.allowed_envs.is_empty()
                        && k.profile.is_none()
                })
            {
                return Some(secret);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    if let Some(secret) = cached_secret
        && let Ok(items) = admin
            .inference_models_detailed(inference_url, &secret)
            .await
    {
        return items;
    }

    synthesize_detailed_models(provider_models, router_settings, model_policy)
}

/// Merge gateway `/api/v1/logs/files` with local `zenpie_x::logging::list_log_files` so both
/// `zenpied-runtime*.log` and `zenpie-desktop*.log` are listed without duplicates.
fn merge_log_files(
    remote: Vec<LogFileInfo>,
    local: Vec<zenpie_x::logging::LogFileEntry>,
) -> Vec<LogFileInfo> {
    let mut by_name: BTreeMap<String, LogFileInfo> = BTreeMap::new();
    for item in remote {
        by_name.insert(item.name.clone(), item);
    }
    for entry in local {
        let info = LogFileInfo {
            name: entry.name.clone(),
            path: entry.path.display().to_string(),
            size_bytes: entry.size_bytes,
            modified_at: entry.modified_at,
        };
        match by_name.get_mut(&entry.name) {
            Some(existing) => {
                if info.modified_at > existing.modified_at
                    || (info.modified_at == existing.modified_at
                        && info.size_bytes > existing.size_bytes)
                {
                    *existing = info;
                }
            }
            None => {
                by_name.insert(entry.name, info);
            }
        }
    }
    let mut out: Vec<LogFileInfo> = by_name.into_values().collect();
    out.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.name.cmp(&a.name))
    });
    out
}

async fn load_merged_log_files(admin: &AdminClient, logs_dir: &Path) -> Vec<LogFileInfo> {
    let remote = admin.log_files().await.unwrap_or_default();
    let dir = logs_dir.to_path_buf();
    let local = tokio::task::spawn_blocking(move || zenpie_x::logging::list_log_files(&dir))
        .await
        .unwrap_or_default();
    merge_log_files(remote, local)
}

fn open_directory_in_explorer(dir: &Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer.exe");
        c.arg(dir);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(dir);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(dir);
        c
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("无法打开目录 {}：{e}", dir.display()))
}

fn parse_status_view(raw: &serde_json::Value, fallback: Option<&StatusView>) -> Option<StatusView> {
    if let Some(nested) = raw.get("status").filter(|v| v.is_object())
        && let Ok(view) = serde_json::from_value::<StatusView>(nested.clone())
        && (view.summary.is_some() || !view.items.is_empty() || !view.notices.is_empty())
    {
        return Some(view);
    }
    if let Some(obj) = raw.as_object() {
        let looks_like_status = obj.contains_key("summary")
            || obj.contains_key("items")
            || obj.contains_key("notices")
            || obj.contains_key("tone");
        if looks_like_status && let Ok(view) = serde_json::from_value::<StatusView>(raw.clone()) {
            return Some(view);
        }
    }
    fallback.cloned()
}

fn build_plugin_action_call(action_id: &str, payload: serde_json::Value) -> serde_json::Value {
    match payload {
        serde_json::Value::Object(mut map) => {
            map.insert(
                "action".into(),
                serde_json::Value::String(action_id.to_string()),
            );
            serde_json::Value::Object(map)
        }
        serde_json::Value::Null => serde_json::json!({ "action": action_id }),
        other => serde_json::json!({ "action": action_id, "payload": other }),
    }
}

async fn fetch_plugin_ui(
    admin: &AdminClient,
    host: &LocalHost,
    plugin_id: &str,
) -> (Option<PluginUiDescribe>, Option<StatusView>, Option<String>) {
    let is_local = host.plugins().iter().any(|p| p.id == plugin_id);
    let describe_res: Result<PluginUiDescribe, String> = if is_local {
        match host
            .ui_call(
                plugin_id,
                "describe",
                serde_json::json!({ "module": "default" }),
            )
            .await
            .map_err(|e| e.to_string())
            .and_then(|v| serde_json::from_value::<PluginUiDescribe>(v).map_err(|e| e.to_string()))
        {
            Ok(d) => Ok(d),
            Err(local_err) => admin
                .plugin_ui_describe(plugin_id, "default")
                .await
                .map_err(|_| local_err),
        }
    } else {
        match admin.plugin_ui_describe(plugin_id, "default").await {
            Ok(d) => Ok(d),
            Err(gw_err) => host
                .ui_call(
                    plugin_id,
                    "describe",
                    serde_json::json!({ "module": "default" }),
                )
                .await
                .map_err(|_| gw_err.to_string())
                .and_then(|v| {
                    serde_json::from_value::<PluginUiDescribe>(v).map_err(|e| e.to_string())
                }),
        }
    };

    let render_res: Result<serde_json::Value, String> = if is_local {
        match host
            .ui_call(
                plugin_id,
                "render-view",
                serde_json::json!({ "module": "default", "query": {} }),
            )
            .await
        {
            Ok(v) => Ok(v),
            Err(local_err) => admin
                .plugin_ui_render_view(plugin_id, "default", &serde_json::json!({}))
                .await
                .map_err(|_| local_err.to_string()),
        }
    } else {
        match admin
            .plugin_ui_render_view(plugin_id, "default", &serde_json::json!({}))
            .await
        {
            Ok(v) => Ok(v),
            Err(gw_err) => host
                .ui_call(
                    plugin_id,
                    "render-view",
                    serde_json::json!({ "module": "default", "query": {} }),
                )
                .await
                .map_err(|_| gw_err.to_string()),
        }
    };

    let (describe, desc_err) = match describe_res {
        Ok(d) => (Some(d), None),
        Err(e) => (None, Some(e)),
    };
    let fallback_status = describe.as_ref().and_then(|d| d.status.as_ref());
    let (status_view, render_err) = match render_res {
        Ok(raw) => (parse_status_view(&raw, fallback_status), None),
        Err(e) => (fallback_status.cloned(), Some(e)),
    };
    let error = if describe.is_none() && status_view.is_none() {
        desc_err.or(render_err)
    } else {
        None
    };
    (describe, status_view, error)
}

fn live_agent_rows(host: &LocalHost, config_dir: &Path, data_dir: &Path) -> Vec<LiveAgentRow> {
    let states = host.agent_sync_states();
    let detections = host.detect_agents();
    let policies = crate::agent_sync::load_agent_sync_policies(config_dir);
    let plugins_dir = data_dir.join("plugins");
    host.plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .map(|p| {
            let (detected, binary_path) = detections.get(&p.id).cloned().unwrap_or((false, None));
            let last_snapshot = states.get(&p.id).map(|s| s.last_snapshot_id.clone());
            let rules_support = crate::agent_sync::rules_support_from_manifest(&plugins_dir, &p.id);
            let private_state = crate::agent_sync::inspect_agent_private_state(&plugins_dir, &p.id);
            let policy = policies.get(&p.id).cloned().unwrap_or_default();
            LiveAgentRow {
                plugin_id: p.id,
                name: p.name,
                version: p.version,
                active: p.state == LocalState::Active,
                detected,
                binary_path,
                last_snapshot,
                rules_support,
                private_state,
                policy,
            }
        })
        .collect()
}

fn push_global_rules(config_dir: &Path, tx: &UnboundedSender<Update>) {
    if let Ok(snap) = crate::agent_sync::load_global_rules_snapshot(config_dir) {
        let _ = tx.send(Update::GlobalRules(snap));
    }
}

fn ota_snapshot(updater: &DesktopUpdater) -> OtaSnapshot {
    OtaSnapshot {
        prefs: updater.prefs().clone(),
        state: updater.state().clone(),
        topbar_hint: updater.topbar_hint(),
        auto_disabled: DesktopUpdater::auto_disabled(),
    }
}

fn session_autostart_config(exe: &Path) -> zenpie_x::autostart::AutostartConfig {
    crate::win_install::autostart_desktop_config(exe)
}

fn manual_ota_check_feedback(state: &UpdateState, auto_downloading: bool) -> Option<Update> {
    match state {
        UpdateState::UpToDate => Some(Update::Notice(format!(
            "当前已是最新版本 v{}",
            env!("CARGO_PKG_VERSION")
        ))),
        UpdateState::Available(offer) => Some(Update::Notice(if auto_downloading {
            format!("发现新版本 v{}，正在后台自动下载…", offer.version)
        } else {
            format!("发现新版本 v{}，可前往设置页下载更新", offer.version)
        })),
        UpdateState::Failed(err) => Some(Update::Error(format!("检查更新失败：{err}"))),
        UpdateState::Ready(prep) => Some(Update::Notice(format!(
            "更新包 v{} 已校验就绪，点击「立即重启更新」应用",
            prep.version
        ))),
        UpdateState::Downloading { version } => {
            Some(Update::Notice(format!("正在下载并校验更新 v{version}…")))
        }
        UpdateState::Idle | UpdateState::Checking => None,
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
    let mut inference_url: Option<String> = None;
    if let Ok(mut status) = admin.status().await {
        status.skills_enabled = effective_skills_enabled(status.skills_enabled, host);
        inference_url = Some(
            if status.inference_addr.starts_with("http://")
                || status.inference_addr.starts_with("https://")
            {
                status.inference_addr.clone()
            } else {
                format!("http://{}", status.inference_addr)
            },
        );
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
            agent_count: host.detected_agent_ids().len(),
            pool_count: pools.len(),
            key_count,
            healthy_keys,
        }));
    }
    let _ = tx.send(Update::KeyPools(pools));
    if let Ok(caps) = admin.provider_capabilities().await {
        let descriptors: Vec<ProviderDescriptorInfo> = caps
            .iter()
            .cloned()
            .map(ProviderDescriptorInfo::from)
            .collect();
        let _ = tx.send(Update::Providers(descriptors));
        let _ = tx.send(Update::ProviderCapabilities(caps));
    } else if let Ok(providers) = admin.providers().await {
        let _ = tx.send(Update::Providers(providers));
    }
    let provider_models = match admin.provider_models().await {
        Ok(models) => {
            let _ = tx.send(Update::ProviderModels(models.clone()));
            models
        }
        Err(_) => ProviderModelsResponse::default(),
    };
    if let Ok(servers) = admin.mcp_servers().await {
        let _ = tx.send(Update::McpServers(servers));
    }
    if let Ok(mcp_cfg) = admin.mcp_config().await {
        let _ = tx.send(Update::McpConfig(mcp_cfg));
    }
    if let Ok(mcp_search) = admin.mcp_search().await {
        let _ = tx.send(Update::McpSearch(mcp_search));
    }
    let active_mcp = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "mcp")
        })
        .map(|p| p.id.as_str())
        .unwrap_or(BUILTIN_MCP_HUB_ID);
    if let Ok(mcp_settings) = admin.settings(active_mcp, "default").await {
        let _ = tx.send(Update::McpSettings(mcp_settings));
    }
    let router_cfg_opt = admin.router_config().await.ok();
    if let Some(router_cfg) = &router_cfg_opt {
        let _ = tx.send(Update::RouterConfig(router_cfg.clone()));
    }
    let active_router = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })
        .map(|p| p.id.as_str())
        .unwrap_or("router-core");
    let router_settings = match admin.settings(active_router, "default").await {
        Ok(val) if val.as_object().is_some_and(|o| !o.is_empty()) => val,
        Ok(val) => router_cfg_opt
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok())
            .unwrap_or(val),
        Err(_) => router_cfg_opt
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok())
            .unwrap_or(serde_json::Value::Null),
    };
    if !router_settings.is_null() {
        let _ = tx.send(Update::RouterSettings(router_settings.clone()));
    }
    if plugins.iter().any(|p| p.id == "provider-std")
        && let Ok(mut std_settings) = admin.settings("provider-std", "default").await
    {
        // 旧版桌面端把自定义中转存成了插件读不到的数组，这里一次性迁移成插件认的对象格式
        if let Some(migrated) = crate::hub::migrate_provider_std_settings(&std_settings) {
            match admin
                .put_settings("provider-std", "default", &migrated)
                .await
            {
                Ok(_) => std_settings = migrated,
                Err(e) => tracing::warn!("provider-std 自定义中转迁移失败，下次刷新重试：{e}"),
            }
        }
        let _ = tx.send(Update::ProviderStdSettings(std_settings));
    }
    let _ = tx.send(Update::Peers(peers));
    let api_keys = match admin.api_keys().await {
        Ok(keys) => {
            let _ = tx.send(Update::ApiKeys(keys.clone()));
            keys
        }
        Err(_) => Vec::new(),
    };
    if let Ok(keys) = admin.admin_keys().await {
        let _ = tx.send(Update::AdminKeys(keys));
    }
    if let Ok(profiles) = admin.zone_profiles().await {
        let _ = tx.send(Update::ZoneProfiles(profiles));
    }
    let model_policy = match admin.model_policy().await {
        Ok(policy) => {
            let _ = tx.send(Update::ModelPolicy(policy.clone()));
            policy
        }
        Err(_) => ModelPolicyDto::default(),
    };
    let detailed_models = if let Some(inf_url) = inference_url.as_deref() {
        fetch_detailed_models(
            admin,
            host,
            &host.dirs().data,
            inf_url,
            &api_keys,
            &provider_models,
            &router_settings,
            &model_policy,
        )
        .await
    } else {
        synthesize_detailed_models(&provider_models, &router_settings, &model_policy)
    };
    let _ = tx.send(Update::DetailedModels(detailed_models));
    if let Ok(net_cfg) = admin.network_config().await {
        let _ = tx.send(Update::NetworkConfig(net_cfg));
    }
    let _ = tx.send(Update::Logs(logs));
    if let Ok(pipeline) = admin.pipeline().await {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
    if let Ok(protocol) = admin.protocol().await {
        let _ = tx.send(Update::Protocol(protocol));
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

#[derive(Clone)]
struct PluginSyncContext {
    plugins: PluginCenter,
    admin: AdminClient,
    host: Arc<LocalHost>,
    matrix: Matrix,
    config_dir: PathBuf,
    data_dir: PathBuf,
    tx: UnboundedSender<Update>,
    auto_update_plugins: Arc<AtomicBool>,
    batch_update_in_flight: Arc<AtomicBool>,
}

struct AtomicFlagGuard(Arc<AtomicBool>);

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn format_safe_plugin_update_notice(outcome: &BatchUpdateOutcome, manual: bool) -> Option<String> {
    let mut succeeded_labels = Vec::new();
    let mut rolled_back_count = 0usize;
    for res in &outcome.applied {
        if res.applied {
            let label = match (&res.id, &res.version) {
                (Some(id), Some(ver)) => format!("{id} v{ver}"),
                (Some(id), None) => id.clone(),
                (None, Some(ver)) => format!("v{ver}"),
                (None, None) => "插件".into(),
            };
            succeeded_labels.push(label);
        } else {
            rolled_back_count += 1;
        }
    }
    let review_count = outcome.needs_individual_review.len();
    let failed_count = rolled_back_count + outcome.failed.len();

    if !succeeded_labels.is_empty() {
        let verb = if manual {
            "已更新"
        } else {
            "已自动更新"
        };
        let preview = if succeeded_labels.len() <= 3 {
            succeeded_labels.join("、")
        } else {
            format!("{} 等", succeeded_labels[..3].join("、"))
        };
        let mut msg = format!("{verb} {} 个安全插件（{preview}）", succeeded_labels.len());
        if review_count > 0 {
            msg.push_str(&format!(
                "；另有 {review_count} 个插件涉及高风险权限变更需手动确认"
            ));
        }
        if failed_count > 0 {
            msg.push_str(&format!("；{failed_count} 个更新失败已跳过"));
        }
        return Some(msg);
    }

    if review_count > 0 {
        let mut msg = format!("{review_count} 个插件涉及高风险权限变更需手动确认，未自动应用");
        if failed_count > 0 {
            msg.push_str(&format!("；另有 {failed_count} 个检查或更新失败"));
        }
        return Some(msg);
    }

    if failed_count > 0 {
        if manual {
            let detail = outcome
                .failed
                .first()
                .map(|(id, err)| format!("{id}：{err}"))
                .unwrap_or_else(|| "部分插件更新失败已回退".into());
            return Some(format!(
                "安全插件更新失败（共 {failed_count} 项，例如 {detail}）"
            ));
        }
        return None;
    }

    if manual {
        Some("当前没有可一键更新的安全插件（已锁定或高风险更新需手动处理）".into())
    } else {
        None
    }
}

async fn run_safe_plugin_updates(ctx: &PluginSyncContext, manual: bool) {
    if ctx.batch_update_in_flight.swap(true, Ordering::AcqRel) {
        if manual {
            let _ = ctx
                .tx
                .send(Update::Notice("正在后台更新安全插件，请稍候…".into()));
        }
        return;
    }
    let _guard = AtomicFlagGuard(Arc::clone(&ctx.batch_update_in_flight));
    match ctx.plugins.batch_update_unchanged_local().await {
        Ok(outcome) => {
            if !outcome.applied.is_empty() {
                let _ = ctx.tx.send(Update::Agents(live_agent_rows(
                    &ctx.host,
                    &ctx.config_dir,
                    &ctx.data_dir,
                )));
                push_plugins_local(&ctx.plugins, false, &ctx.tx).await;
                if let Ok(s) = snapshot(&ctx.admin, &ctx.host, &ctx.matrix).await {
                    let _ = ctx.tx.send(s);
                }
                push_runtime_views(&ctx.admin, &ctx.host, &ctx.tx).await;
            }
            if let Some(msg) = format_safe_plugin_update_notice(&outcome, manual) {
                let _ = ctx.tx.send(Update::Notice(msg));
            }
        }
        Err(e) => {
            if manual {
                let _ = ctx
                    .tx
                    .send(Update::Error(format!("安全插件批量更新失败：{e}")));
            } else {
                tracing::warn!("automatic safe plugin update check failed: {e}");
            }
        }
    }
}

/// 后台异步执行安全插件批量更新（严格遵循 ADR-0013，跳过锁定项与高风险权限变更项）。
fn spawn_safe_plugin_updates(ctx: PluginSyncContext, manual: bool) {
    tokio::spawn(async move {
        run_safe_plugin_updates(&ctx, manual).await;
    });
}

/// 后台异步执行 SWR/强制索引同步，不阻塞主事件循环与本地视图；
/// 若用户已开启「自动更新安全插件」，同步完成后自动为未锁定且无权限扩张的插件应用补丁。
fn spawn_catalog_sync(ctx: PluginSyncContext, force: bool, mark_seen: bool) {
    let _ = ctx.tx.send(Update::CatalogSyncing(true));
    tokio::spawn(async move {
        let res = ctx.plugins.sync_catalog(None, force, mark_seen).await;
        let mut has_candidates = false;
        match res {
            Ok(remote) => {
                let offline_sources: Vec<String> = remote
                    .sources
                    .iter()
                    .filter(|s| s.outcome == "offline" || s.error.is_some())
                    .map(|s| match &s.error {
                        Some(err) => format!("{}（{}）", s.source, err),
                        None => s.source.clone(),
                    })
                    .collect();
                let _ = ctx.tx.send(Update::RemoteCatalog(remote));
                if let Ok(local) = ctx.plugins.local_snapshot().await {
                    has_candidates = local.installed.iter().any(is_safe_batch_update_candidate);
                    let _ = ctx.tx.send(Update::LocalPlugins(local));
                }
                if force && !offline_sources.is_empty() {
                    let _ = ctx.tx.send(Update::Notice(format!(
                        "无法连接插件订阅源（{}），当前展示本地缓存结果，请检查网络或代理设置",
                        offline_sources.join("、")
                    )));
                }
            }
            Err(e) => {
                if force {
                    let _ = ctx.tx.send(Update::Error(e.to_string()));
                }
            }
        }
        let _ = ctx.tx.send(Update::CatalogSyncing(false));
        if has_candidates && ctx.auto_update_plugins.load(Ordering::Acquire) {
            run_safe_plugin_updates(&ctx, false).await;
        }
    });
}

async fn push_traces(
    admin: &AdminClient,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) {
    let _ = tx.send(Update::Traces(federated_traces(admin, nodes).await));
}

/// 轻量监控推送：仅响应 `monitor.updated` 并发读取日志、调用链、总览健康计数与观测器状态，
/// 避免重拉静态配置/插件目录/外部网络。
async fn push_monitor_views(
    admin: &AdminClient,
    host: &LocalHost,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) {
    let (pools, logs, plugins, status, pipeline, traces) = tokio::join!(
        admin.keypools(),
        admin.logs(),
        admin.plugins(),
        admin.status(),
        admin.pipeline(),
        federated_traces(admin, nodes),
    );
    if let Ok(pools) = pools {
        if let Ok(mut status) = status {
            status.skills_enabled = effective_skills_enabled(status.skills_enabled, host);
            let plugins = plugins.unwrap_or_default();
            let local_plugins = host.plugins();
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
                agent_count: host.detected_agent_ids().len(),
                pool_count: pools.len(),
                key_count,
                healthy_keys,
            }));
        }
        let _ = tx.send(Update::KeyPools(pools));
    }
    if let Ok(logs) = logs {
        let _ = tx.send(Update::Logs(logs));
    }
    let _ = tx.send(Update::Traces(traces));
    if let Ok(pipeline) = pipeline {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
}

/// 后端 SSE 事件到本地视图刷新动作的纯分类映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SseAction {
    /// 实时日志/追踪/凭据健康度推送（轻量路径）。
    Monitor,
    /// 存储空间统计变更（缓存清理等）。
    Storage,
    /// 观测器熔断/队列健康变更。
    Pipeline,
    /// 全量本地视图同步（严禁发起外网拉取；`refresh_traces` 仅在首连/重连时为 true）。
    Full { refresh_traces: bool },
    /// 未知事件或心跳，忽略。
    Ignore,
}

fn classify_sse_event(event: &str) -> SseAction {
    match event {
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
        | "network.updated"
        | "router.changed"
        | "mcp.changed"
        | "skills.changed"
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
enum StartupBackoffOutcome {
    RetryNow,
    Exit,
}

fn startup_retry_delay_secs(attempt: u32) -> u64 {
    u64::from(attempt.clamp(1, 3))
}

async fn wait_startup_retry_backoff(
    delay: Duration,
    commands: &mut UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
    autostart_cfg: &zenpie_x::autostart::AutostartConfig,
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
                    let _ = tx.send(Update::Notice("正在重试启动本机网关…".into()));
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
                Some(_) => {}
            }
        }
    }
}

async fn run(
    mut commands: UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let autostart_cfg = session_autostart_config(&exe);
    let _ = tx.send(Update::Autostart(
        autostart::is_enabled(&autostart_cfg).unwrap_or(false),
    ));

    let daemon_path = exe.with_file_name(format!("zenpied{}", std::env::consts::EXE_SUFFIX));
    let mut start_attempt: u32 = 0;
    let ctl = loop {
        match DaemonCtl::start(&DaemonOptions::new(daemon_path.clone())).await {
            Ok(c) => break c,
            Err(e) => {
                start_attempt = start_attempt.saturating_add(1);
                let delay = Duration::from_secs(startup_retry_delay_secs(start_attempt));
                if tx
                    .send(Update::Error(format!(
                        "本地服务暂未就绪，正在自动重试：{e}"
                    )))
                    .is_err()
                {
                    return Ok(());
                }
                if wait_startup_retry_backoff(delay, &mut commands, tx, &autostart_cfg).await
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
    let mut inference_url = ctl.inference_url().to_string();
    let mut admin = ctl.admin().clone();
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
    let mut matrix = Matrix::new(admin.clone(), Some(host.clone()));
    let mut plugins = PluginCenter::new(
        admin.clone(),
        Some(host.clone()),
        data_dir.clone(),
        cache_dir.clone(),
    );

    // 首帧立即推送本地总览、已装插件、缓存目录、全局 AGENTS.md、Agent 状态与日志（绝不等待外网）
    push_global_rules(&config_dir, tx);
    let _ = tx.send(Update::Agents(live_agent_rows(
        &host,
        &config_dir,
        &data_dir,
    )));
    if let Ok(s) = snapshot(&admin, &host, &matrix).await {
        let _ = tx.send(s);
    }
    push_plugins_local(&plugins, false, tx).await;
    push_runtime_views(&admin, &host, tx).await;
    let _ = tx.send(Update::LogFiles(
        load_merged_log_files(&admin, &dirs.logs).await,
    ));
    if recovered_after_retry {
        let _ = tx.send(Update::Notice("本机网关已连接就绪".into()));
    }

    let mut managed_nodes = load_managed_nodes(data_dir.clone()).await;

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
    let plugin_batch_update_in_flight = Arc::new(AtomicBool::new(false));
    let make_sync_ctx =
        |plugins: &PluginCenter, admin: &AdminClient, matrix: &Matrix| PluginSyncContext {
            plugins: plugins.clone(),
            admin: admin.clone(),
            host: Arc::clone(&host),
            matrix: matrix.clone(),
            config_dir: config_dir.clone(),
            data_dir: data_dir.clone(),
            tx: tx.clone(),
            auto_update_plugins: Arc::clone(&auto_update_plugins),
            batch_update_in_flight: Arc::clone(&plugin_batch_update_in_flight),
        };

    enum OtaBgEvent {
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
    let (ota_bg_tx, mut ota_bg_rx) = unbounded_channel::<OtaBgEvent>();

    // Phase 1：冷启动后台延后任务（1.5s 后异步运行 SWR 索引同步与 6h 缓存 OTA 检查，绝不阻塞首帧，§4.3 第 4 条）
    {
        let bg_ctx = make_sync_ctx(&plugins, &admin, &matrix);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            spawn_catalog_sync(bg_ctx, false, false);
        });
    }
    if !hydrated_ota
        && let Some(u) = &updater
        && !DesktopUpdater::auto_disabled()
        && u.prefs().auto_check
    {
        // 只把网络请求放到后台任务，状态迁移与后台替换器句柄一律归唯一权威 `updater` 持有，
        // 避免丢弃临时 `DesktopUpdater` 提前关闭 Windows helper 管道或导致「立即重启更新」失步。
        let (_, bg_cfg, bg_cache) = u.background_check_params();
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
                result,
            });
        });
    }

    let mut stream = None;
    let mut sse_reconnect_at: Option<tokio::time::Instant> = None;
    let mut restarting_for_update = false;
    let mut closing_for_tray = false;
    let mut manual_check_in_flight = false;
    let mut pending_manual_download = false;
    let quota_in_flight = Arc::new(AtomicBool::new(false));
    loop {
        if stream.is_none() && sse_reconnect_at.is_none_or(|at| tokio::time::Instant::now() >= at) {
            match tokio::time::timeout(Duration::from_secs(5), admin.events()).await {
                Ok(Ok(s)) => {
                    stream = Some(s);
                    sse_reconnect_at = None;
                    let _ = tx.send(Update::SseConnected(true));
                }
                Ok(Err(e)) => {
                    let _ = tx.send(Update::SseConnected(false));
                    if tx.send(Update::Error(e.to_string())).is_err() {
                        break;
                    }
                    sse_reconnect_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
                }
                Err(_) => {
                    let _ = tx.send(Update::SseConnected(false));
                    if tx
                        .send(Update::Error(
                            "连接本机网关实时事件流超时，正在重试…".into(),
                        ))
                        .is_err()
                    {
                        break;
                    }
                    sse_reconnect_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
                }
            }
        }
        let reconnect_deadline = sse_reconnect_at;
        tokio::select! {
            _ = tx.closed() => break,
            _ = async {
                if let Some(at) = reconnect_deadline {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if stream.is_none() => {}
            Some(bg) = ota_bg_rx.recv() => {
                if let Some(u) = &mut updater {
                    match bg {
                        OtaBgEvent::Checked { manual, result } => {
                            // 若用户已手动发起强制检查，忽略迟到的启动后台缓存检查结果，防止提前覆盖 Checking 状态。
                            if !manual && manual_check_in_flight {
                                continue;
                            }
                            if manual {
                                manual_check_in_flight = false;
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
                                && let Some(feedback) = manual_ota_check_feedback(
                                    u.state(),
                                    auto_download_offer.is_some(),
                                )
                            {
                                let _ = tx.send(feedback);
                            }
                            if let Some(offer) = auto_download_offer {
                                let version = offer.version.clone();
                                match u.begin_background_download(version.clone()) {
                                    Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
                                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                        let bg_ota_tx = ota_bg_tx.clone();
                                        tokio::spawn(async move {
                                            let result = zenpie_x::ota::download_and_stage(
                                                &dl_client,
                                                &dl_cfg,
                                                &offer,
                                                &dl_data,
                                                &dl_target,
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
                                            let _ = tx.send(Update::Error(format!(
                                                "启动自动下载失败：{e}"
                                            )));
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
                            let is_manual =
                                manual || std::mem::take(&mut pending_manual_download);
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
                                        let _ = tx.send(Update::Error(format!(
                                            "准备更新包 v{version} 失败：{e}"
                                        )));
                                    }
                                }
                            }
                        }
                        OtaBgEvent::Staged {
                            manual,
                            version,
                            result: Err(e),
                        } => {
                            let is_manual =
                                manual || std::mem::take(&mut pending_manual_download);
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
            }
            req = commands.recv() => {
                let Some(cmd) = req else { break };
                match cmd {
                    Command::Hub { request, reply } => {
                        let is_mut = crate::hub::is_mutating(&request);
                        let cred_mut = crate::hub::mutates_credentials(&request);
                        let refresh_target = crate::hub::model_refresh_target(&request);
                        if matches!(*request, crate::hub::Request::SkillsConfirm { .. }) {
                            if let Some(message) = crate::hub::run(*request, &admin, &host, reply).await {
                                if let Ok(update) = snapshot(&admin, &host, &matrix).await {
                                    let _ = tx.send(update);
                                }
                                let _ = tx.send(Update::Notice(message));
                            }
                        } else {
                            let (admin, host, matrix, tx) =
                                (admin.clone(), host.clone(), matrix.clone(), tx.clone());
                            tokio::spawn(async move {
                                if let Some(message) =
                                    crate::hub::run(*request, &admin, &host, reply).await
                                {
                                    if is_mut {
                                        if let Ok(update) = snapshot(&admin, &host, &matrix).await {
                                            let _ = tx.send(update);
                                        }
                                        push_runtime_views(&admin, &host, &tx).await;
                                        if cred_mut
                                            && let Ok(quotas) =
                                                admin.provider_quotas_configured().await
                                        {
                                            let _ = tx.send(Update::ProviderQuotas(quotas));
                                        }
                                        if let Some((plugin_id, provider_id)) = refresh_target {
                                            let m_admin = admin.clone();
                                            let m_host = host.clone();
                                            let m_tx = tx.clone();
                                            tokio::spawn(async move {
                                                let req = RefreshProviderModelsRequest {
                                                    plugin_id,
                                                    provider_id,
                                                    sync_routes: true,
                                                };
                                                if let Ok(resp) =
                                                    m_admin.refresh_provider_models(&req).await
                                                {
                                                    let _ = m_tx.send(Update::ProviderModels(resp));
                                                    push_runtime_views(&m_admin, &m_host, &m_tx)
                                                        .await;
                                                }
                                            });
                                        }
                                    }
                                    let _ = tx.send(Update::Notice(message));
                                }
                            });
                        }
                    }
                    Command::SaveMatrix(row) => {
                        match matrix.set(row.capability, row.assignment.clone()).await {
                            Ok(_) => {
                                let _ = tx.send(Update::Saved(row));
                            }
                            Err(MatrixError::NoHub("mcp")) if row.capability == Capability::Mcp => {
                                match save_builtin_mcp_assignments(
                                    &admin,
                                    std::slice::from_ref(&row.assignment),
                                )
                                .await
                                {
                                    Ok(()) => {
                                        let _ = tx.send(Update::Saved(row));
                                        push_runtime_views(&admin, &host, tx).await;
                                    }
                                    Err(e) => {
                                        let _ = tx.send(Update::Error(e));
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e.to_string()));
                            }
                        }
                    }
                    Command::SaveMatrixBatch(rows) => {
                        if let Some(first) = rows.first() {
                            let cap = first.capability;
                            let assignments: Vec<_> =
                                rows.iter().map(|r| r.assignment.clone()).collect();
                            match matrix.set_batch(cap, &assignments).await {
                                Ok(_) => {
                                    let _ = tx.send(Update::SavedBatch(rows));
                                }
                                Err(MatrixError::NoHub("mcp")) if cap == Capability::Mcp => {
                                    match save_builtin_mcp_assignments(&admin, &assignments).await {
                                        Ok(()) => {
                                            let _ = tx.send(Update::SavedBatch(rows));
                                            push_runtime_views(&admin, &host, tx).await;
                                        }
                                        Err(e) => {
                                            let _ = tx.send(Update::Error(e));
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.send(Update::Error(e.to_string()));
                                }
                            }
                        }
                    }
                    Command::RefreshProviderQuotas => {
                        if !quota_in_flight.swap(true, Ordering::AcqRel) {
                            let _ = tx.send(Update::ProviderQuotasLoading(true));
                            let q_admin = admin.clone();
                            let q_tx = tx.clone();
                            let q_guard = Arc::clone(&quota_in_flight);
                            tokio::spawn(async move {
                                match q_admin.provider_quotas_configured().await {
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
                        spawn_catalog_sync(make_sync_ctx(&plugins, &admin, &matrix), force, mark_seen);
                    }
                    Command::RefreshPluginsLocal { mark_seen } => {
                        push_plugins_local(&plugins, mark_seen, tx).await;
                    }
                    Command::ApplySafePluginUpdates => {
                        spawn_safe_plugin_updates(make_sync_ctx(&plugins, &admin, &matrix), true);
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
                        Ok(dialog) if dialog_allows_safe_auto_update(&dialog) => {
                            let sha = dialog.new_combined_sha256.clone();
                            match plugins.confirm_and_apply(&dialog, &sha).await {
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
                                    let _ = tx.send(Update::Agents(live_agent_rows(
                                        &host,
                                        &config_dir,
                                        &data_dir,
                                    )));
                                    push_plugins_local(&plugins, false, tx).await;
                                    if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                        let _ = tx.send(s);
                                    }
                                    push_runtime_views(&admin, &host, tx).await;
                                }
                                Err(e) => {
                                    let _ = tx.send(Update::Error(e.to_string()));
                                }
                            }
                        }
                        Ok(dialog) => {
                            let _ = tx.send(Update::Approval(dialog));
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    },
                    Command::PreviewInstall { id, source, host: h } => match plugins.preview_install(&id, source.as_deref(), h).await {
                        Ok(dialog) => { let _ = tx.send(Update::Approval(dialog)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::ConfirmApply { dialog, confirmed_sha256 } => {
                        match plugins.confirm_and_apply(&dialog, &confirmed_sha256).await {
                            Ok(res) => {
                                let msg = if res.applied {
                                    if dialog.from_version.is_none() {
                                        format!("{} 已安装 v{}", dialog.plugin_id, dialog.to_version)
                                    } else {
                                        format!("{} 已更新至 v{}", dialog.plugin_id, dialog.to_version)
                                    }
                                } else {
                                    format!(
                                        "{} 更新失败已回退至 v{}",
                                        dialog.plugin_id,
                                        res.rolled_back.unwrap_or_default()
                                    )
                                };
                                let _ = tx.send(Update::Notice(msg));
                                let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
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
                            let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RemovePlugin { id, host: h } => match plugins.remove_plugin(&id, h).await {
                        Ok(()) => {
                            let _ = tx.send(Update::Notice(format!("已卸载插件 {id}")));
                            let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::SetPluginEnabled { id, host: h, enabled } => match plugins.set_enabled(&id, h, enabled).await {
                        Ok(()) => {
                            let verb = if enabled { "已启用" } else { "已停用" };
                            let _ = tx.send(Update::Notice(format!("{verb}插件 {id}")));
                            let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::SwitchExclusive { id, slot, host: h } => match plugins.switch_exclusive(&id, &slot, h).await {
                        Ok(()) => {
                            let _ = tx.send(Update::Notice(format!("已将 {id} 切换为 {slot} 槽位激活插件")));
                            let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::SetPluginPinned { id, host: h, pinned } => match plugins.set_pinned(&id, h, pinned).await {
                        Ok(()) => {
                            let verb = if pinned { "已锁定版本" } else { "已取消版本锁定" };
                            let _ = tx.send(Update::Notice(format!("{id} {verb}")));
                            push_plugins_local(&plugins, false, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::SwitchPluginToRegistrySource { id, host: h } => {
                        tracing::debug!(plugin = %id, host = ?h, "switching local plugin to subscribed registry source");
                        match plugins.switch_plugin_to_registry_source(&id) {
                            Ok(source_id) => {
                                let _ = tx.send(Update::Notice(format!(
                                    "已将 {id} 切换回 {source_id} 订阅源，可立即检测更新"
                                )));
                                push_plugins_local(&plugins, false, tx).await;
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!(
                                    "切换 {id} 订阅源失败：{e}"
                                )));
                            }
                        }
                    }
                    Command::ReloadPlugin { id, host: h } => match plugins.reload_plugin(&id, h).await {
                        Ok(()) => {
                            let _ = tx.send(Update::Notice(format!("已热重载插件 {id}")));
                            let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::ConfirmPlugin { id, host: h, expected_sha256 } => match plugins.confirm_plugin(&id, h, &expected_sha256).await {
                        Ok(()) => {
                            let _ = tx.send(Update::Notice(format!("已确认信任插件 {id}")));
                            let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
                            push_plugins_local(&plugins, false, tx).await;
                            if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::PluginAction { request, reply } => {
                        match *request {
                            PluginDrawerRequest::ListSources => {
                                let out = plugins
                                    .sources()
                                    .await
                                    .map(PluginDrawerResponse::Sources)
                                    .map_err(|e| e.to_string());
                                let _ = reply.send(out);
                            }
                            PluginDrawerRequest::AddSource { id, repository, index_url } => {
                                let out = match plugins.add_source(&id, &repository, index_url.as_deref()).await {
                                    Ok(_) => {
                                        let _ = tx.send(Update::Notice(format!("已添加插件订阅源 {id}")));
                                        spawn_catalog_sync(
                                            make_sync_ctx(&plugins, &admin, &matrix),
                                            true,
                                            false,
                                        );
                                        plugins
                                            .sources()
                                            .await
                                            .map(PluginDrawerResponse::Sources)
                                            .map_err(|e| e.to_string())
                                    }
                                    Err(e) => Err(e.to_string()),
                                };
                                let _ = reply.send(out);
                            }
                            PluginDrawerRequest::RemoveSource { id } => {
                                let out = match plugins.remove_source(&id).await {
                                    Ok(()) => {
                                        let _ = tx.send(Update::Notice(format!("已移除插件订阅源 {id}")));
                                        push_plugins_local(&plugins, false, tx).await;
                                        plugins
                                            .sources()
                                            .await
                                            .map(PluginDrawerResponse::Sources)
                                            .map_err(|e| e.to_string())
                                    }
                                    Err(e) => Err(e.to_string()),
                                };
                                let _ = reply.send(out);
                            }
                            PluginDrawerRequest::PreviewInstallRepo { repository } => {
                                let out = match plugins.preview_install_repo(&repository).await {
                                    Ok(dialog) => {
                                        let _ = tx.send(Update::Approval(dialog));
                                        Ok(PluginDrawerResponse::PreviewReady)
                                    }
                                    Err(e) => Err(e.to_string()),
                                };
                                let _ = reply.send(out);
                            }
                            PluginDrawerRequest::LoadDetail { id, host: h, module } => {
                                let plugins = plugins.clone();
                                tokio::spawn(async move {
                                    let out = match tokio::time::timeout(
                                        Duration::from_secs(15),
                                        plugins.load_plugin_detail(&id, h, &module),
                                    )
                                    .await
                                    {
                                        Ok(res) => res
                                            .map(PluginDrawerResponse::Detail)
                                            .map_err(|e| e.to_string()),
                                        Err(_) => Err("读取插件配置超时，请点击右上角刷新重试".into()),
                                    };
                                    let _ = reply.send(out);
                                });
                            }
                            PluginDrawerRequest::SaveDetail { id, host: h, module, granted_hosts, settings } => {
                                match plugins
                                    .save_plugin_detail(&id, h, &module, granted_hosts.as_deref(), &settings)
                                    .await
                                {
                                    Ok(detail) => {
                                        let _ = reply.send(Ok(PluginDrawerResponse::Detail(detail)));
                                        let _ = tx.send(Update::Notice(format!("已保存 {id} 权限与设置")));
                                        if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                            let _ = tx.send(s);
                                        }
                                        push_runtime_views(&admin, &host, tx).await;
                                    }
                                    Err(e) => {
                                        let _ = reply.send(Err(e.to_string()));
                                    }
                                }
                            }
                        }
                    }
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
                    Command::AddPeer(req) => match admin.add_peer(&req).await {
                        Ok(info) => {
                            let _ = tx.send(Update::Notice(format!(
                                "已添加对等节点 {}（{}）",
                                info.name, info.id
                            )));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::UpdatePeer { id, req } => match admin.update_peer(&id, &req).await {
                        Ok(info) => {
                            let _ = tx.send(Update::Notice(format!(
                                "已更新对等节点 {}（{}）",
                                info.name, info.id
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
                    Command::CreateApiKey(req) => {
                        let label = req.label.clone();
                        match admin.add_api_key(&req).await {
                            Ok(resp) => {
                                let _ = tx.send(Update::IssuedKey(IssuedKeyBanner {
                                    kind: "推理面 API Key".into(),
                                    id: resp.id,
                                    label,
                                    secret: resp.secret,
                                }));
                                let _ = tx.send(Update::Notice("已签发新推理面 API Key（请及时保存明文）".into()));
                                push_runtime_views(&admin, &host, tx).await;
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::RemoveApiKey { id } => match admin.remove_api_key(&id).await {
                        Ok(_) => {
                            let _ = tx.send(Update::Notice(format!("已吊销推理面 API Key {id}")));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::CreateAdminKey { label } => match admin.add_admin_key(&label).await {
                        Ok(resp) => {
                            let _ = tx.send(Update::IssuedKey(IssuedKeyBanner {
                                kind: "管理面 Admin Key".into(),
                                id: resp.id,
                                label,
                                secret: resp.secret,
                            }));
                            let _ = tx.send(Update::Notice("已签发新管理 Key（请及时保存明文）".into()));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RemoveAdminKey { id } => match admin.remove_admin_key(&id).await {
                        Ok(_) => {
                            let _ = tx.send(Update::Notice(format!("已吊销管理 Key {id}")));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::AddZoneProfile(profile) => match admin.add_zone_profile(&profile).await {
                        Ok(saved) => {
                            let _ = tx.send(Update::Notice(format!("已新增安全域策略 {}", saved.id)));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::UpdateZoneProfile(profile) => match admin.update_zone_profile(&profile).await {
                        Ok(saved) => {
                            let _ = tx.send(Update::Notice(format!("已更新安全域策略 {}", saved.id)));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RemoveZoneProfile { id } => match admin.remove_zone_profile(&id).await {
                        Ok(_) => {
                            let _ = tx.send(Update::Notice(format!("已删除安全域策略 {id}")));
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RestartDaemon => {
                        let _ = tx.send(Update::Notice("正在排空并重启本机网关…".into()));
                        if let Some(c) = ctl.take() {
                            let _ = c.stop().await;
                        } else {
                            let _ = admin.shutdown().await;
                            tokio::time::sleep(Duration::from_millis(400)).await;
                        }
                        match DaemonCtl::start(&DaemonOptions::new(daemon_path.clone())).await {
                            Ok(new_ctl) => {
                                inference_url = new_ctl.inference_url().to_string();
                                admin = new_ctl.admin().clone();
                                ctl = Some(new_ctl);
                                matrix = Matrix::new(admin.clone(), Some(host.clone()));
                                plugins = PluginCenter::new(
                                    admin.clone(),
                                    Some(host.clone()),
                                    data_dir.clone(),
                                    cache_dir.clone(),
                                );
                                stream = None;
                                sse_reconnect_at = None;
                                let _ = tx.send(Update::SseConnected(false));
                                if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                    let _ = tx.send(s);
                                }
                                push_plugins_local(&plugins, false, tx).await;
                                push_runtime_views(&admin, &host, tx).await;
                                let _ = tx.send(Update::Notice("本机网关已完成排空重启".into()));
                            }
                            Err(e) => {
                                stream = None;
                                sse_reconnect_at =
                                    Some(tokio::time::Instant::now() + Duration::from_secs(2));
                                let _ = tx.send(Update::SseConnected(false));
                                let _ = tx.send(Update::Error(format!("重启本机网关失败：{e}")));
                            }
                        }
                    }
                    Command::ShutdownDaemon => {
                        let res = if let Some(c) = ctl.take() {
                            c.stop().await.map_err(|e| e.to_string())
                        } else {
                            admin.shutdown().await.map(|_| ()).map_err(|e| e.to_string())
                        };
                        match res {
                            Ok(()) => {
                                stream = None;
                                sse_reconnect_at =
                                    Some(tokio::time::Instant::now() + Duration::from_secs(2));
                                let _ = tx.send(Update::SseConnected(false));
                                let _ = tx.send(Update::Notice("本机网关已排空停止".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!("停止本机网关失败：{e}")));
                            }
                        }
                    }
                    Command::SetPoolStrategy { plugin, pool, strategy } => {
                        match admin.set_pool_strategy(&plugin, &pool, &strategy).await {
                            Ok(_) => {
                                let _ = tx.send(Update::Notice(format!("{plugin}/{pool} 策略已切为 {strategy}")));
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
                                if let Ok(quotas) = admin.provider_quotas_configured().await {
                                    let _ = tx.send(Update::ProviderQuotas(quotas));
                                }
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::RefreshProviderModels {
                        plugin_id,
                        provider_id,
                        sync_routes,
                    } => {
                        let _ = tx.send(Update::ProviderModelsRefreshing(true));
                        let m_admin = admin.clone();
                        let m_host = host.clone();
                        let m_tx = tx.clone();
                        tokio::spawn(async move {
                            let req = RefreshProviderModelsRequest {
                                plugin_id,
                                provider_id,
                                sync_routes,
                            };
                            match m_admin.refresh_provider_models(&req).await {
                                Ok(resp) => {
                                    let total: usize =
                                        resp.providers.iter().map(|p| p.models.len()).sum();
                                    let added_routes = resp.routes_added.len();
                                    let msg = if added_routes > 0 {
                                        format!(
                                            "模型目录已刷新（共 {total} 个模型，已增量追加 {added_routes} 条路由）"
                                        )
                                    } else {
                                        format!("模型目录已刷新（共 {total} 个模型）")
                                    };
                                    let _ = m_tx.send(Update::ProviderModels(resp));
                                    push_runtime_views(&m_admin, &m_host, &m_tx).await;
                                    let _ = m_tx.send(Update::Notice(msg));
                                }
                                Err(e) => {
                                    let _ = m_tx
                                        .send(Update::Error(format!("刷新上游模型目录失败：{e}")));
                                }
                            }
                            let _ = m_tx.send(Update::ProviderModelsRefreshing(false));
                        });
                    }
                    Command::TestMcpServer { id } => {
                        let t_admin = admin.clone();
                        let t_tx = tx.clone();
                        tokio::spawn(async move {
                            match t_admin.test_mcp_server(&id).await {
                                Ok(res) => {
                                    let msg = if res.ok {
                                        match res.tool_count {
                                            Some(n) => format!(
                                                "MCP 服务「{id}」连通正常（{n} 个工具 · {}ms）",
                                                res.latency_ms
                                            ),
                                            None => format!(
                                                "MCP 服务「{id}」连通正常（{}ms）",
                                                res.latency_ms
                                            ),
                                        }
                                    } else {
                                        format!(
                                            "MCP 服务「{id}」连通测试失败：{}",
                                            res.message.as_deref().unwrap_or("未知错误")
                                        )
                                    };
                                    let _ = t_tx.send(Update::McpServerTested(res));
                                    let _ = t_tx.send(Update::Notice(msg));
                                }
                                Err(e) => {
                                    let _ = t_tx.send(Update::Error(format!(
                                        "测试 MCP 服务「{id}」失败：{e}"
                                    )));
                                }
                            }
                        });
                    }
                    Command::DeleteMcpServer { id } => match admin.delete_mcp_server(&id).await {
                        Ok(_) => {
                            if let Ok(update) = snapshot(&admin, &host, &matrix).await {
                                let _ = tx.send(update);
                            }
                            push_runtime_views(&admin, &host, tx).await;
                            let _ = tx.send(Update::Notice(format!(
                                "已删除 MCP 服务「{id}」并清理关联凭据池"
                            )));
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    },
                    Command::SaveMcpSearchSources { plugin_id, sources } => {
                        let custom_hosts = crate::hub::custom_search_hosts(&sources);
                        match crate::hub::ensure_hosts_granted(&admin, &plugin_id, &custom_hosts)
                            .await
                        {
                            Ok(()) => {
                                let has_active_external_mcp = admin
                                    .plugins()
                                    .await
                                    .ok()
                                    .is_some_and(|ps| {
                                        ps.iter().any(|p| {
                                            p.id == plugin_id
                                                && matches!(p.state, PluginState::Active { .. })
                                                && p.slots.iter().any(|s| s.slot == "mcp")
                                        })
                                    });
                                let save_res = if !has_active_external_mcp
                                    && plugin_id == BUILTIN_MCP_HUB_ID
                                {
                                    let dto = crate::hub::search_sources_to_dto(&sources);
                                    admin.put_mcp_search(&dto).await
                                } else {
                                    let current = admin
                                        .settings(&plugin_id, "default")
                                        .await
                                        .unwrap_or_else(|_| serde_json::json!({}));
                                    let next = crate::hub::apply_search_sources_to_settings(
                                        &current, &sources,
                                    );
                                    admin.put_settings(&plugin_id, "default", &next).await
                                };
                                match save_res {
                                    Ok(_) => {
                                        push_runtime_views(&admin, &host, tx).await;
                                        let _ = tx.send(Update::Notice("联网搜索源配置已保存".into()));
                                    }
                                    Err(e) => {
                                        let _ = tx.send(Update::Error(e.to_string()));
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e));
                            }
                        }
                    }
                    Command::SaveRouterSettings(next) => {
                        match admin.put_settings("router-core", "default", &next).await {
                            Ok(_) => {
                                push_runtime_views(&admin, &host, tx).await;
                                let _ =
                                    tx.send(Update::Notice("模型路由与默认模型配置已保存".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e.to_string()));
                            }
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
                    Command::SaveProtocol(cfg) => {
                        match admin.put_protocol(&cfg).await {
                            Ok(status) => {
                                let _ = tx.send(Update::Protocol(status));
                                let _ = tx.send(Update::Notice("协议转换配置已更新".into()));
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
                    Command::SaveGlobalRules { content } => {
                        match crate::agent_sync::save_global_rules(&config_dir, &content) {
                            Ok(snap) => {
                                let _ = tx.send(Update::GlobalRules(snap));
                                let _ = tx.send(Update::Agents(live_agent_rows(
                                    &host,
                                    &config_dir,
                                    &data_dir,
                                )));
                                if let Ok(st) = admin.sync_status().await {
                                    let _ = tx.send(Update::Sync(st));
                                }
                                let _ = tx.send(Update::Notice("全局指令规则（AGENTS.md）已保存".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e));
                            }
                        }
                    }
                    Command::SaveAgentSyncPolicy { plugin_id, policy } => {
                        match crate::agent_sync::save_agent_sync_policy(
                            &config_dir,
                            &plugin_id,
                            policy,
                        ) {
                            Ok(_) => {
                                let _ = tx.send(Update::Agents(live_agent_rows(
                                    &host,
                                    &config_dir,
                                    &data_dir,
                                )));
                                let _ = tx.send(Update::Notice(format!(
                                    "已保存 {plugin_id} 接管模式与同步维度"
                                )));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e));
                            }
                        }
                    }
                    Command::PlanAgentSync { plugin_id, policy } => {
                        let _ = crate::agent_sync::save_agent_sync_policy(
                            &config_dir,
                            &plugin_id,
                            policy.clone(),
                        );
                        match crate::agent_sync::plan_agent_sync_with_policy(
                            &admin,
                            &host,
                            &config_dir,
                            &data_dir,
                            &inference_url,
                            &plugin_id,
                            &policy,
                        )
                        .await
                        {
                            Ok(preview) => {
                                let _ = tx.send(Update::AgentPreview { plugin_id, preview });
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e));
                            }
                        }
                    }
                    Command::PlanAgentUnsync { plugin_id } => {
                        match crate::agent_sync::plan_agent_unsync(&host, &plugin_id, None, None)
                            .await
                        {
                            Ok(preview) => {
                                let _ = tx.send(Update::AgentPreview { plugin_id, preview });
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(e));
                            }
                        }
                    }
                    Command::ApplyAgentSync { plugin_id, preview } => {
                        let digest = preview.digest.clone();
                        match host.apply(&preview, &digest) {
                            Ok(snap_id) => {
                                let mut notice = format!("{plugin_id} 配置已原子落盘");
                                if let Some(action) =
                                    crate::agent_sync::zed_credential_sync_for_preview(
                                        &plugin_id,
                                        &preview,
                                        &inference_url,
                                    )
                                {
                                    match action {
                                        crate::agent_sync::ZedCredentialSync::Write { api_url } => {
                                            let store =
                                                crate::agent_sync::AgentKeyStore::in_data_dir(
                                                    &data_dir,
                                                );
                                            match crate::agent_sync::ensure_agent_api_key(
                                                &admin, &store, "zed",
                                            )
                                            .await
                                            {
                                                Ok(key) => {
                                                    let _ = tx.send(Update::ZedCredentials(
                                                        ZedCredentialUpdate {
                                                            api_url,
                                                            api_key: Some(key),
                                                        },
                                                    ));
                                                    notice = format!(
                                                        "{plugin_id} 配置已原子落盘，并已同步 Zed 系统钥匙串凭据（重启 Zed 即可看到全部 ZenPie 模型）"
                                                    );
                                                }
                                                Err(err) => {
                                                    notice = format!(
                                                        "{plugin_id} 配置已落盘，但同步 Zed 钥匙串凭据失败：{err}"
                                                    );
                                                }
                                            }
                                        }
                                        crate::agent_sync::ZedCredentialSync::Delete {
                                            api_url,
                                        } => {
                                            let _ = tx.send(Update::ZedCredentials(
                                                ZedCredentialUpdate {
                                                    api_url,
                                                    api_key: None,
                                                },
                                            ));
                                            notice = format!(
                                                "{plugin_id} 已解绑并清理 Zed 系统钥匙串凭据"
                                            );
                                        }
                                    }
                                }
                                let _ = tx.send(Update::AgentSynced {
                                    plugin_id: plugin_id.clone(),
                                    snapshot: snap_id,
                                });
                                let _ = tx.send(Update::Agents(live_agent_rows(
                                    &host,
                                    &config_dir,
                                    &data_dir,
                                )));
                                let _ = tx.send(Update::Notice(notice));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::RollbackAgentSync { plugin_id, snapshot: snap_id } => {
                        match host.rollback(&snap_id) {
                            Ok(()) => {
                                let _ = tx.send(Update::Agents(live_agent_rows(
                                    &host,
                                    &config_dir,
                                    &data_dir,
                                )));
                                let _ = tx.send(Update::Notice(format!("{plugin_id} 已一键回滚至快照 {snap_id}")));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::RedetectAgents => {
                        let detections = host.redetect_agents();
                        let rows = live_agent_rows(&host, &config_dir, &data_dir);
                        let detected_active =
                            rows.iter().filter(|r| r.active && r.detected).count();
                        let detected_total = detections.values().filter(|(d, _)| *d).count();
                        let _ = tx.send(Update::Agents(rows));
                        if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                            let _ = tx.send(s);
                        }
                        push_runtime_views(&admin, &host, tx).await;
                        let notice = if detected_total == 0 {
                            "重新检测完成：本机暂未检测到已安装的 AI 工具".to_string()
                        } else if detected_active == detected_total {
                            format!("重新检测完成：本机已检测到 {detected_total} 个 AI 工具")
                        } else {
                            format!(
                                "重新检测完成：本机已检测到 {detected_total} 个 AI 工具（其中 {detected_active} 个已启用）"
                            )
                        };
                        let _ = tx.send(Update::Notice(notice));
                    }
                    Command::SetAutostart(enabled) => {
                        if enabled {
                            match autostart::enable(&autostart_cfg) {
                                Ok(EnableOutcome::Enabled) => {
                                    let _ = tx.send(Update::Autostart(true));
                                    let _ = tx.send(Update::Notice("已开启登录自启".into()));
                                }
                                Ok(EnableOutcome::RequiresApproval) => {
                                    let _ = tx.send(Update::Autostart(false));
                                    let _ = tx.send(Update::Notice(
                                        "已提交登录项，请在系统设置「登录项与扩展」中允许 ZenPie"
                                            .into(),
                                    ));
                                }
                                Err(e) => {
                                    let _ = tx.send(Update::Autostart(
                                        autostart::is_enabled(&autostart_cfg).unwrap_or(false),
                                    ));
                                    let _ = tx.send(Update::Error(e));
                                }
                            }
                        } else {
                            match autostart::disable(&autostart_cfg) {
                                Ok(()) => {
                                    let _ = tx.send(Update::Autostart(false));
                                    let _ = tx.send(Update::Notice("已关闭登录自启".into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(Update::Autostart(
                                        autostart::is_enabled(&autostart_cfg).unwrap_or(false),
                                    ));
                                    let _ = tx.send(Update::Error(e));
                                }
                            }
                        }
                    }
                    Command::SetUpdatePrefs(prefs) => {
                        let prev_auto_plugins = auto_update_plugins.load(Ordering::Acquire);
                        let next_auto_plugins = prefs.auto_update_plugins;
                        if let Some(u) = &mut updater {
                            match u.set_prefs(prefs) {
                                Ok(()) => {
                                    auto_update_plugins
                                        .store(next_auto_plugins, Ordering::Release);
                                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                    let _ = tx.send(Update::Notice("更新偏好已保存".into()));
                                    if !prev_auto_plugins && next_auto_plugins {
                                        let ctx = make_sync_ctx(&plugins, &admin, &matrix);
                                        tokio::spawn(async move {
                                            if let Ok(local) = ctx.plugins.local_snapshot().await
                                                && local
                                                    .installed
                                                    .iter()
                                                    .any(is_safe_batch_update_candidate)
                                            {
                                                run_safe_plugin_updates(&ctx, false).await;
                                            }
                                        });
                                    }
                                }
                                Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                            }
                        } else {
                            match prefs.save(&config_dir) {
                                Ok(()) => {
                                    auto_update_plugins
                                        .store(next_auto_plugins, Ordering::Release);
                                    let _ = tx.send(Update::Notice("更新偏好已保存".into()));
                                    if !prev_auto_plugins && next_auto_plugins {
                                        let ctx = make_sync_ctx(&plugins, &admin, &matrix);
                                        tokio::spawn(async move {
                                            if let Ok(local) = ctx.plugins.local_snapshot().await
                                                && local
                                                    .installed
                                                    .iter()
                                                    .any(is_safe_batch_update_candidate)
                                            {
                                                run_safe_plugin_updates(&ctx, false).await;
                                            }
                                        });
                                    }
                                }
                                Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                            }
                        }
                    }
                    Command::OtaCheck => {
                        if let Some(u) = &mut updater {
                            match u.begin_background_check() {
                                Ok(Some((bg_client, bg_cfg, bg_cache))) => {
                                    manual_check_in_flight = true;
                                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                    let bg_ota_tx = ota_bg_tx.clone();
                                    tokio::spawn(async move {
                                        let result = zenpie_x::ota::check_latest_cached(
                                            &bg_client, &bg_cfg, &bg_cache, true,
                                        )
                                        .await;
                                        let _ = bg_ota_tx.send(OtaBgEvent::Checked {
                                            manual: true,
                                            result,
                                        });
                                    });
                                }
                                Ok(None) => {
                                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                    if matches!(u.state(), UpdateState::Checking) {
                                        manual_check_in_flight = true;
                                    } else if let Some(feedback) =
                                        manual_ota_check_feedback(u.state(), false)
                                    {
                                        let _ = tx.send(feedback);
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                    let _ = tx.send(Update::Error(format!("检查更新失败：{e}")));
                                }
                            }
                        } else {
                            let _ = tx.send(Update::Error("更新器未初始化，无法检查更新".into()));
                        }
                    }
                    Command::OtaDownload(offer) => {
                        if let Some(u) = &mut updater {
                            if matches!(u.state(), UpdateState::Downloading { .. }) {
                                pending_manual_download = true;
                                let _ = tx.send(Update::Ota(ota_snapshot(u)));
                            } else if let UpdateState::Ready(prep) = u.state() {
                                let ready_ver = prep.version.clone();
                                let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                let _ = tx.send(Update::Notice(format!(
                                    "更新包 v{ready_ver} 已校验就绪，点击「立即重启更新」应用"
                                )));
                            } else {
                                let version = offer.version.clone();
                                match u.begin_background_download(version.clone()) {
                                    Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
                                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                        let bg_ota_tx = ota_bg_tx.clone();
                                        tokio::spawn(async move {
                                            let result = zenpie_x::ota::download_and_stage(
                                                &dl_client,
                                                &dl_cfg,
                                                &offer,
                                                &dl_data,
                                                &dl_target,
                                            )
                                            .await;
                                            let _ = bg_ota_tx.send(OtaBgEvent::Staged {
                                                manual: true,
                                                version,
                                                result,
                                            });
                                        });
                                    }
                                    Err(e) => {
                                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                                        let _ = tx.send(Update::Error(format!(
                                            "无法开始下载更新：{e}"
                                        )));
                                    }
                                }
                            }
                        } else {
                            let _ = tx.send(Update::Error("更新器未初始化，无法下载更新".into()));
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
                            if res.applied {
                                push_global_rules(&config_dir, tx);
                                let _ = tx.send(Update::Agents(live_agent_rows(
                                    &host,
                                    &config_dir,
                                    &data_dir,
                                )));
                            }
                            push_runtime_views(&admin, &host, tx).await;
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    },
                    Command::SyncPush { message } => {
                        match admin.sync_push(message.as_deref()).await {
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
                        }
                    }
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
                    Command::SyncExportSnapshot {
                        include_secrets,
                        reply,
                    } => {
                        let out = admin
                            .sync_export(include_secrets)
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|snap| {
                                serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())
                            });
                        let _ = reply.send(out);
                    }
                    Command::SyncImportSnapshot { json, reply } => {
                        let parsed = serde_json::from_str::<SyncGatewaySnapshot>(&json)
                            .map_err(|e| format!("快照 JSON 格式无效：{e}"));
                        let out = match parsed {
                            Ok(snap) => match admin.sync_import(&snap).await {
                                Ok(res) => {
                                    let msg = format!(
                                        "已导入 {} 个配置项（重封装凭据 {} 条）",
                                        res.applied_files.len(),
                                        res.imported_secrets
                                    );
                                    push_global_rules(&config_dir, tx);
                                    if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                        let _ = tx.send(s);
                                    }
                                    push_runtime_views(&admin, &host, tx).await;
                                    let _ = tx.send(Update::Notice(msg.clone()));
                                    Ok(msg)
                                }
                                Err(e) => Err(e.to_string()),
                            },
                            Err(e) => Err(e),
                        };
                        let _ = reply.send(out);
                    }
                    Command::SetMcpEnabled(enabled) => {
                        let mut first_err: Option<String> = None;
                        if let Err(e) = admin
                            .put_mcp_config(&UpdateMcpConfigRequest {
                                enabled: Some(enabled),
                                assignments: None,
                                search: None,
                            })
                            .await
                        {
                            first_err = Some(e.to_string());
                        }
                        if !enabled
                            && first_err.is_none()
                            && let Ok(gw_plugins) = admin.plugins().await
                        {
                            // Ensure any active external `Slot::Mcp` plugin is also disabled so
                            // `Status.mcp_enabled` (`bus.active(Slot::Mcp).is_some() || cfg.mcp.enabled`)
                            // genuinely turns off even on upgrades from external `mcp-hub.wasm`.
                            for p in gw_plugins {
                                let is_mcp_slot = p.slots.iter().any(|s| s.slot == "mcp");
                                let is_active = p.enabled
                                    || matches!(p.state, PluginState::Active { .. });
                                if is_mcp_slot
                                    && is_active
                                    && let Err(e) = admin.disable(&p.id).await
                                {
                                    first_err = Some(e.to_string());
                                    break;
                                }
                            }
                        }
                        match first_err {
                            None => {
                                if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                    let _ = tx.send(s);
                                }
                                push_runtime_views(&admin, &host, tx).await;
                                let _ = tx.send(Update::Notice(if enabled {
                                    "已启用 MCP 工具中心".into()
                                } else {
                                    "已停用并隐藏 MCP 工具中心".into()
                                }));
                            }
                            Some(e) => {
                                let _ = tx.send(Update::Error(format!(
                                    "更新 MCP 工具开关失败：{e}"
                                )));
                            }
                        }
                    }
                    Command::SetSkillsEnabled(enabled) => {
                        let mut ext_err: Option<String> = None;
                        if !enabled && let Some(ext_id) = host.active_skills_plugin() {
                            // Disable any active external `Slot::Skills` plugin so turning off
                            // Skills genuinely hides the hub instead of staying pinned ON.
                            if let Err(e) = host.set_enabled(&ext_id, false).await {
                                ext_err = Some(e.to_string());
                            }
                        }
                        let gw_res = admin
                            .put_skills_config(&SkillsConfigDto { enabled })
                            .await
                            .map_err(|e| e.to_string());
                        let local_res = host
                            .set_builtin_skills_enabled(enabled)
                            .map_err(|e| e.to_string());
                        match (ext_err, gw_res, local_res) {
                            (None, Ok(_), Ok(())) => {
                                let _ = host.refresh().await;
                                if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                    let _ = tx.send(s);
                                }
                                push_runtime_views(&admin, &host, tx).await;
                                let _ = tx.send(Update::Notice(if enabled {
                                    "已启用技能库".into()
                                } else {
                                    "已停用并隐藏技能库".into()
                                }));
                            }
                            (Some(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                                let _ = tx.send(Update::Error(format!(
                                    "更新技能库开关失败：{e}"
                                )));
                            }
                        }
                    }
                    Command::SaveMcpSearch(cfg) => {
                        let custom_hosts = crate::hub::custom_search_dto_hosts(&cfg);
                        let mcp_plugin_id = admin
                            .plugins()
                            .await
                            .ok()
                            .and_then(|ps| active_mcp_plugin_id(&ps))
                            .unwrap_or_else(|| BUILTIN_MCP_HUB_ID.to_string());
                        match crate::hub::ensure_hosts_granted(
                            &admin,
                            &mcp_plugin_id,
                            &custom_hosts,
                        )
                        .await
                        {
                            Ok(()) => match admin.put_mcp_search(&cfg).await {
                                Ok(_) => {
                                    let _ = tx.send(Update::McpSearch(cfg));
                                    push_runtime_views(&admin, &host, tx).await;
                                    let _ = tx.send(Update::Notice("联网搜索源配置已保存".into()));
                                }
                                Err(e) => {
                                    let _ = tx.send(Update::Error(format!(
                                        "保存联网搜索源失败：{e}"
                                    )));
                                }
                            },
                            Err(e) => {
                                let _ = tx.send(Update::Error(e));
                            }
                        }
                    }
                    Command::SaveRouterConfig(cfg) => match admin.put_router_config(&cfg).await {
                        Ok(_) => {
                            push_runtime_views(&admin, &host, tx).await;
                            let _ =
                                tx.send(Update::Notice("模型路由与默认模型配置已保存".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(format!("保存模型路由配置失败：{e}")));
                        }
                    },
                    Command::UpdateProviderModelsSelection(req) => {
                        match admin.put_provider_models_selection(&req).await {
                            Ok(resp) => {
                                let _ = tx.send(Update::ProviderModels(resp));
                                push_runtime_views(&admin, &host, tx).await;
                                let _ = tx.send(Update::Notice("已更新模型开关".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!("更新模型开关失败：{e}")));
                            }
                        }
                    }
                    Command::SaveModelPolicy(policy) => {
                        match admin.put_model_policy(&policy).await {
                            Ok(saved) => {
                                let _ = tx.send(Update::ModelPolicy(saved));
                                if let Ok(s) = snapshot(&admin, &host, &matrix).await {
                                    let _ = tx.send(s);
                                }
                                push_runtime_views(&admin, &host, tx).await;
                                let _ = tx.send(Update::Notice("已保存模型与上下文策略".into()));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!(
                                    "保存模型与上下文策略失败：{e}"
                                )));
                            }
                        }
                    }
                    Command::LoadNetworkConfig => match admin.network_config().await {
                        Ok(cfg) => {
                            let _ = tx.send(Update::NetworkConfig(cfg));
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(format!("读取网络与代理配置失败：{e}")));
                        }
                    },
                    Command::SaveNetworkConfig(cfg) => {
                        match admin.put_network_config(&cfg).await {
                            Ok(saved) => {
                                if let Some(u) = &mut updater
                                    && let Err(err) = u.refresh_http_client()
                                {
                                    tracing::warn!(
                                        "刷新桌面端更新器 HTTP 代理客户端失败：{err}"
                                    );
                                }
                                if let Err(err) = host.refresh_http_client() {
                                    tracing::warn!(
                                        "刷新本机插件宿主 HTTP 代理客户端失败：{err}"
                                    );
                                }
                                let _ = tx.send(Update::NetworkConfig(saved));
                                let _ = tx.send(Update::Notice(
                                    "已保存网络与代理配置并立即生效".into(),
                                ));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!(
                                    "保存网络与代理配置失败：{e}"
                                )));
                            }
                        }
                    }
                    Command::TestNetworkProxy { config, test_url } => {
                        let _ = tx.send(Update::NetworkTesting(true));
                        let t_admin = admin.clone();
                        let t_tx = tx.clone();
                        tokio::spawn(async move {
                            let req = NetworkTestRequest { config, test_url };
                            match t_admin.test_network_proxy(&req).await {
                                Ok(res) => {
                                    let msg = format!(
                                        "代理连通测试成功：HTTP {}（{}ms · {}）",
                                        res.status, res.latency_ms, res.source
                                    );
                                    let _ = t_tx.send(Update::NetworkTestResult(Ok(res)));
                                    let _ = t_tx.send(Update::Notice(msg));
                                }
                                Err(e) => {
                                    let msg = e.to_string();
                                    let _ = t_tx.send(Update::NetworkTestResult(Err(msg.clone())));
                                    let _ = t_tx.send(Update::Error(format!(
                                        "代理连通测试失败：{msg}"
                                    )));
                                }
                            }
                            let _ = t_tx.send(Update::NetworkTesting(false));
                        });
                    }
                    Command::LoadLogFiles => {
                        let l_admin = admin.clone();
                        let l_dir = dirs.logs.clone();
                        let l_tx = tx.clone();
                        tokio::spawn(async move {
                            let files = load_merged_log_files(&l_admin, &l_dir).await;
                            let _ = l_tx.send(Update::LogFiles(files));
                        });
                    }
                    Command::LoadLogTail { file, lines } => {
                        let _ = tx.send(Update::LogTailLoading(true));
                        let l_admin = admin.clone();
                        let l_dir = dirs.logs.clone();
                        let l_tx = tx.clone();
                        tokio::spawn(async move {
                            let max_lines = if lines == 0 { 200 } else { lines.min(5000) };
                            let content_res = match l_admin.log_tail(&file, max_lines).await {
                                Ok(resp) => Ok(resp.content),
                                Err(gw_err) => {
                                    let dir = l_dir.clone();
                                    let fname = file.clone();
                                    tokio::task::spawn_blocking(move || {
                                        zenpie_x::logging::read_log_tail(
                                            &dir,
                                            Path::new(&fname),
                                            max_lines,
                                        )
                                    })
                                    .await
                                    .map_err(|e| e.to_string())
                                    .and_then(|r| r.map_err(|_| gw_err.to_string()))
                                }
                            };
                            match content_res {
                                Ok(content) => {
                                    let _ = l_tx.send(Update::LogTail { file, content });
                                }
                                Err(e) => {
                                    let _ = l_tx.send(Update::Error(format!(
                                        "读取日志文件「{file}」失败：{e}"
                                    )));
                                }
                            }
                            let _ = l_tx.send(Update::LogTailLoading(false));
                        });
                    }
                    Command::OpenLogsDir => match open_directory_in_explorer(&dirs.logs) {
                        Ok(()) => {
                            let _ = tx.send(Update::Notice(format!(
                                "已打开日志目录：{}",
                                dirs.logs.display()
                            )));
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e));
                        }
                    },
                    Command::LoadPluginUi(plugin_id) => {
                        let _ = tx.send(Update::PluginUiLoading {
                            plugin_id: plugin_id.clone(),
                            loading: true,
                        });
                        let p_admin = admin.clone();
                        let p_host = host.clone();
                        let p_tx = tx.clone();
                        tokio::spawn(async move {
                            let (describe, status_view, error) =
                                fetch_plugin_ui(&p_admin, &p_host, &plugin_id).await;
                            let _ = p_tx.send(Update::PluginUiLoaded {
                                plugin_id: plugin_id.clone(),
                                describe,
                                status_view,
                                error,
                            });
                            let _ = p_tx.send(Update::PluginUiLoading {
                                plugin_id,
                                loading: false,
                            });
                        });
                    }
                    Command::InvokePluginAction {
                        plugin_id,
                        action_id,
                        payload,
                    } => {
                        let p_admin = admin.clone();
                        let p_host = host.clone();
                        let p_tx = tx.clone();
                        tokio::spawn(async move {
                            let call = build_plugin_action_call(&action_id, payload);
                            let is_local = p_host.plugins().iter().any(|p| p.id == plugin_id);
                            let invoke_res: Result<serde_json::Value, String> = if is_local {
                                match p_host
                                    .ui_call(
                                        &plugin_id,
                                        "invoke-action",
                                        serde_json::json!({ "module": "default", "call": call }),
                                    )
                                    .await
                                {
                                    Ok(v) => Ok(v),
                                    Err(local_err) => p_admin
                                        .plugin_ui_invoke_action(&plugin_id, "default", &call)
                                        .await
                                        .map_err(|_| local_err.to_string()),
                                }
                            } else {
                                match p_admin
                                    .plugin_ui_invoke_action(&plugin_id, "default", &call)
                                    .await
                                {
                                    Ok(v) => Ok(v),
                                    Err(gw_err) => p_host
                                        .ui_call(
                                            &plugin_id,
                                            "invoke-action",
                                            serde_json::json!({
                                                "module": "default",
                                                "call": call,
                                            }),
                                        )
                                        .await
                                        .map_err(|_| gw_err.to_string()),
                                }
                            };
                            match invoke_res {
                                Ok(res) => {
                                    let msg = res
                                        .get("message")
                                        .and_then(serde_json::Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string)
                                        .unwrap_or_else(|| {
                                            format!("已执行插件 {plugin_id} 操作 {action_id}")
                                        });
                                    let (describe, status_view, error) =
                                        fetch_plugin_ui(&p_admin, &p_host, &plugin_id).await;
                                    let _ = p_tx.send(Update::PluginUiLoaded {
                                        plugin_id: plugin_id.clone(),
                                        describe,
                                        status_view,
                                        error,
                                    });
                                    push_runtime_views(&p_admin, &p_host, &p_tx).await;
                                    let _ = p_tx.send(Update::Notice(msg));
                                }
                                Err(e) => {
                                    let _ = p_tx.send(Update::Error(format!(
                                        "执行插件 {plugin_id} 操作 {action_id} 失败：{e}"
                                    )));
                                }
                            }
                        });
                    }
                    Command::RecreateWindowsShortcuts => {
                        let s_dirs = dirs.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            crate::win_install::ensure_windows_shortcuts(&s_dirs)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r);
                        match res {
                            Ok(_report) => {
                                let info = crate::win_install::windows_install_info(&dirs);
                                let _ = tx.send(Update::InstallInfo(info));
                                let _ = tx.send(Update::Notice(
                                    "已重新创建桌面与开始菜单快捷方式".into(),
                                ));
                            }
                            Err(e) => {
                                let _ = tx.send(Update::Error(format!(
                                    "重新创建快捷方式失败：{e}"
                                )));
                            }
                        }
                    }
                    Command::CloseForTray => {
                        closing_for_tray = true;
                        if let Some(u) = &mut updater {
                            u.cancel_armed_background();
                        }
                        break;
                    }
                }
            }
            ev = async {
                match stream.as_mut() {
                    Some(sse) => sse.next().await,
                    None => std::future::pending().await,
                }
            }, if stream.is_some() => match ev {
                Some(Ok(e)) => match classify_sse_event(&e.event) {
                    SseAction::Monitor => {
                        push_monitor_views(&admin, &host, &managed_nodes, tx).await;
                    }
                    SseAction::Storage => {
                        if let Ok(stats) = admin.storage_stats().await {
                            let _ = tx.send(Update::Storage(stats));
                        }
                    }
                    SseAction::Pipeline => {
                        if let Ok(pipeline) = admin.pipeline().await {
                            let _ = tx.send(Update::Pipeline(pipeline));
                        }
                    }
                    SseAction::Full { refresh_traces } => {
                        // SSE 回调严禁发起外网索引拉取，彻底根除回流请求风暴（11 规范 §4.3 第 3 条）
                        let update = snapshot(&admin, &host, &matrix).await.unwrap_or_else(Update::Error);
                        if tx.send(update).is_err() { break; }
                        push_global_rules(&config_dir, tx);
                        let _ = tx.send(Update::Agents(live_agent_rows(&host, &config_dir, &data_dir)));
                        push_runtime_views(&admin, &host, tx).await;
                        if refresh_traces {
                            managed_nodes = load_managed_nodes(data_dir.clone()).await;
                            push_traces(&admin, &managed_nodes, tx).await;
                        }
                        push_plugins_local(&plugins, false, tx).await;
                    }
                    SseAction::Ignore => {}
                },
                _ => {
                    stream = None;
                    sse_reconnect_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
                    let _ = tx.send(Update::SseConnected(false));
                }
            }
        }
    }

    // 04-cicd-ota.md §5.5.1：用户正常关闭窗口退出时若已有下载就绪的 OTA 更新，
    // 先排空本机 zenpied 释放 Windows 映像锁，再将后台替换器管道交由 OS 在进程退出时唤醒。
    // 隐藏到托盘（`closing_for_tray`）时进程并未退出，严禁提前停止 zenpied 或触发后台替换器。
    if !restarting_for_update
        && !closing_for_tray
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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::json;
    use zenpie_api::{
        LogFileInfo, ModelPolicyDto, ProviderModelFetchStatus, ProviderModelItem,
        ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse, StatusItem, StatusTone,
        StatusView,
    };
    use zenpie_x::logging::LogFileEntry;
    use zenpie_x::ota::{ReleaseOffer, UpdateState};

    use super::{
        Command, SseAction, StartupBackoffOutcome, Update, build_plugin_action_call,
        classify_sse_event, format_safe_plugin_update_notice, manual_ota_check_feedback,
        merge_log_files, parse_status_view, session_autostart_config, startup_retry_delay_secs,
        synthesize_detailed_models, wait_startup_retry_backoff,
    };

    #[test]
    fn classify_sse_event_covers_all_gateway_events() {
        assert_eq!(classify_sse_event("monitor.updated"), SseAction::Monitor);
        assert_eq!(classify_sse_event("storage.changed"), SseAction::Storage);
        assert_eq!(
            classify_sse_event("observer.health_changed"),
            SseAction::Pipeline
        );
        assert_eq!(
            classify_sse_event("hello"),
            SseAction::Full {
                refresh_traces: true
            }
        );
        assert_eq!(
            classify_sse_event("resync"),
            SseAction::Full {
                refresh_traces: true
            }
        );
        for ev in [
            "config.changed",
            "keypool.changed",
            "provider.models_updated",
            "models.policy_updated",
            "network.updated",
            "router.changed",
            "mcp.changed",
            "skills.changed",
            "plugin.settings_changed",
            "plugin.state_changed",
            "plugin.reloaded",
            "plugin.catalog_updated",
            "plugin.index_refreshed",
            "plugin.updates_checked",
            "plugin.updated",
            "plugin.rolled_back",
            "plugin.removed",
            "plugin.sources_changed",
            "plugin.exclusive_switched",
            "peer.state_changed",
            "peer.catalog_changed",
            "pipeline.updated",
            "protocol.updated",
            "sync.status_changed",
        ] {
            assert_eq!(
                classify_sse_event(ev),
                SseAction::Full {
                    refresh_traces: false
                },
                "event {ev} must map to Full local refresh"
            );
        }
        assert_eq!(classify_sse_event("heartbeat"), SseAction::Ignore);
    }

    #[test]
    fn synthesize_detailed_models_applies_policy_disambiguation_and_efforts() {
        let pm = ProviderModelsResponse {
            providers: vec![
                ProviderModelsEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![
                        ProviderModelItem {
                            id: "claude-sonnet-4".into(),
                            enabled: true,
                            limit: Some(ProviderModelLimit {
                                context: Some(1_000_000),
                                output: Some(64_000),
                            }),
                            reasoning_efforts: vec!["high".into(), "low".into()],
                            default_reasoning_effort: Some("medium".into()),
                            ..ProviderModelItem::default()
                        },
                        ProviderModelItem {
                            id: "disabled-model".into(),
                            enabled: false,
                            ..ProviderModelItem::default()
                        },
                    ],
                    ..ProviderModelsEntry::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-copilot".into(),
                    provider_id: "copilot".into(),
                    label: "GitHub Copilot".into(),
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![
                        ProviderModelItem {
                            id: "claude-sonnet-4".into(),
                            enabled: true,
                            limit: Some(ProviderModelLimit {
                                context: Some(200_000),
                                output: Some(16_000),
                            }),
                            reasoning_efforts: vec!["medium".into()],
                            ..ProviderModelItem::default()
                        },
                        ProviderModelItem {
                            id: "gpt-4o-mini".into(),
                            enabled: true,
                            limit: Some(ProviderModelLimit {
                                context: Some(128_000),
                                output: Some(16_384),
                            }),
                            ..ProviderModelItem::default()
                        },
                    ],
                    ..ProviderModelsEntry::default()
                },
            ],
            ..ProviderModelsResponse::default()
        };
        let router = json!({
            "default_route": "claude-sonnet-4",
            "routes": [
                {
                    "name": "claude-sonnet-4",
                    "candidates": [
                        {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"},
                        {"plugin": "provider-copilot", "provider": "copilot", "model": "claude-sonnet-4"}
                    ]
                }
            ]
        });
        let policy = ModelPolicyDto {
            global_max_context_tokens: Some(524_288),
            ..ModelPolicyDto::default()
        };

        let items = synthesize_detailed_models(&pm, &router, &policy);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert!(!ids.contains(&"disabled-model"));
        assert_eq!(ids[0], "claude-sonnet-4");
        assert!(ids.contains(&"anthropic/claude-sonnet-4"));
        assert!(ids.contains(&"copilot/claude-sonnet-4"));
        assert!(ids.contains(&"gpt-4o-mini"));

        let bare = items
            .iter()
            .find(|i| i.id == "claude-sonnet-4")
            .expect("bare");
        assert_eq!(bare.providers.len(), 2);
        assert_eq!(
            bare.reasoning_efforts,
            vec!["low".to_string(), "medium".to_string(), "high".to_string()]
        );
        assert_eq!(bare.limit.as_ref().and_then(|l| l.context), Some(524_288));

        // Smaller native model must NOT be inflated by the 524_288 global cap.
        let mini = items.iter().find(|i| i.id == "gpt-4o-mini").expect("mini");
        assert_eq!(mini.limit.as_ref().and_then(|l| l.context), Some(128_000));
        assert!(mini.reasoning_efforts.is_empty());
    }

    #[test]
    fn merge_log_files_deduplicates_and_combines_gateway_and_desktop_logs() {
        let remote = vec![
            LogFileInfo {
                name: "zenpied-runtime.2026-12-09.log".into(),
                path: "/logs/zenpied-runtime.2026-12-09.log".into(),
                size_bytes: 1200,
                modified_at: 200,
            },
            LogFileInfo {
                name: "zenpie-desktop.2026-12-09.log".into(),
                path: "/logs/zenpie-desktop.2026-12-09.log".into(),
                size_bytes: 300,
                modified_at: 190,
            },
        ];
        let local = vec![
            LogFileEntry {
                name: "zenpie-desktop.2026-12-09.log".into(),
                path: PathBuf::from("/logs/zenpie-desktop.2026-12-09.log"),
                size_bytes: 950,
                modified_at: 210,
            },
            LogFileEntry {
                name: "zenpie-desktop.2026-12-08.log".into(),
                path: PathBuf::from("/logs/zenpie-desktop.2026-12-08.log"),
                size_bytes: 500,
                modified_at: 100,
            },
        ];

        let merged = merge_log_files(remote, local);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].name, "zenpie-desktop.2026-12-09.log");
        assert_eq!(merged[0].size_bytes, 950);
        assert_eq!(merged[1].name, "zenpied-runtime.2026-12-09.log");
        assert_eq!(merged[2].name, "zenpie-desktop.2026-12-08.log");
    }

    #[test]
    fn parse_status_view_and_build_plugin_action_call_handle_v1_1_payloads() {
        let direct = json!({
            "summary": "Connected",
            "tone": "ok",
            "items": [{"label": "Endpoint", "value": "https://api.example.com", "mono": true}]
        });
        let parsed = parse_status_view(&direct, None).expect("direct status view");
        assert_eq!(parsed.summary.as_deref(), Some("Connected"));
        assert_eq!(parsed.tone, StatusTone::Ok);
        assert_eq!(parsed.items.len(), 1);

        let wrapped = json!({
            "status": {
                "summary": "Degraded",
                "tone": "warn",
                "notices": ["Rate limited"]
            }
        });
        let parsed_wrapped = parse_status_view(&wrapped, None).expect("wrapped status view");
        assert_eq!(parsed_wrapped.summary.as_deref(), Some("Degraded"));
        assert_eq!(parsed_wrapped.notices, vec!["Rate limited".to_string()]);

        let fallback = StatusView {
            summary: Some("From describe".into()),
            tone: StatusTone::Neutral,
            items: vec![StatusItem {
                label: "Mode".into(),
                value: "auto".into(),
                tone: StatusTone::Neutral,
                mono: false,
            }],
            notices: vec![],
        };
        let used_fallback = parse_status_view(&json!({"nodes": []}), Some(&fallback))
            .expect("fallback status view");
        assert_eq!(used_fallback, fallback);

        assert_eq!(
            build_plugin_action_call("test_conn", json!({"timeout_ms": 3000})),
            json!({"action": "test_conn", "timeout_ms": 3000})
        );
        assert_eq!(
            build_plugin_action_call("reset", serde_json::Value::Null),
            json!({"action": "reset"})
        );
    }

    #[test]
    fn session_autostart_config_includes_minimized_flag() {
        let exe = Path::new(r"\\?\C:\Users\Alice\.zenpie\bin\zenpie-desktop.exe");
        let cfg = session_autostart_config(exe);
        assert_eq!(
            cfg.program,
            Path::new(r"C:\Users\Alice\.zenpie\bin\zenpie-desktop.exe")
        );
        assert_eq!(
            cfg.args,
            vec![crate::win_install::MINIMIZED_ARG.to_string()]
        );
        assert!(
            zenpie_x::autostart::render_windows_command(&cfg).ends_with(" --minimized"),
            "Windows Run 注册表命令必须包含 --minimized"
        );
    }

    #[test]
    fn manual_ota_check_feedback_emits_conclusive_notice_or_error() {
        let up_to_date = manual_ota_check_feedback(&UpdateState::UpToDate, false);
        assert!(matches!(up_to_date, Some(Update::Notice(msg)) if msg.contains("已是最新版本")));

        let offer = ReleaseOffer {
            version: "0.4.1".into(),
            tag: "v0.4.1".into(),
            asset_name: "zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip".into(),
            download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.4.1/zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip".into(),
            checksum_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.4.1/zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip.sha256".into(),
            notes_url: None,
            is_zip: true,
        };
        let available = manual_ota_check_feedback(&UpdateState::Available(offer.clone()), false);
        assert!(matches!(available, Some(Update::Notice(msg)) if msg.contains("v0.4.1")));

        let auto_dl = manual_ota_check_feedback(&UpdateState::Available(offer), true);
        assert!(matches!(auto_dl, Some(Update::Notice(msg)) if msg.contains("自动下载")));

        let failed = manual_ota_check_feedback(&UpdateState::Failed("timeout".into()), false);
        assert!(matches!(failed, Some(Update::Error(msg)) if msg.contains("timeout")));

        assert!(manual_ota_check_feedback(&UpdateState::Checking, false).is_none());
    }

    #[test]
    fn synthesize_detailed_models_excludes_disabled_legacy_routes_and_unconfigured_providers() {
        let pm = ProviderModelsResponse {
            providers: vec![
                ProviderModelsEntry {
                    plugin_id: "provider-glm".into(),
                    provider_id: "glm-bigmodel-coding".into(),
                    label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                    status: ProviderModelFetchStatus::Ok,
                    selection_mode: "allowlist".into(),
                    models: vec![
                        ProviderModelItem {
                            id: "glm-5.4".into(),
                            enabled: true,
                            ..ProviderModelItem::default()
                        },
                        ProviderModelItem {
                            id: "glm-4.5".into(),
                            enabled: false,
                            ..ProviderModelItem::default()
                        },
                    ],
                    ..ProviderModelsEntry::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-glm".into(),
                    provider_id: "glm-bigmodel".into(),
                    label: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                    status: ProviderModelFetchStatus::Unconfigured,
                    models: vec![ProviderModelItem {
                        id: "glm-5.4".into(),
                        enabled: true,
                        ..ProviderModelItem::default()
                    }],
                    ..ProviderModelsEntry::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux-builder".into(),
                    label: "ZenMux Builder Plan".into(),
                    status: ProviderModelFetchStatus::Ok,
                    selection_mode: "allowlist".into(),
                    models: vec![
                        ProviderModelItem {
                            id: "anthropic/claude-sonnet-4".into(),
                            enabled: true,
                            ..ProviderModelItem::default()
                        },
                        ProviderModelItem {
                            id: "baidu/ernie-x1".into(),
                            enabled: false,
                            ..ProviderModelItem::default()
                        },
                    ],
                    ..ProviderModelsEntry::default()
                },
            ],
            ..ProviderModelsResponse::default()
        };
        let router = json!({
            "routes": [
                {
                    "name": "glm-5.4",
                    "candidates": [
                        {"plugin": "provider-glm", "provider": "glm-bigmodel", "model": "glm-5.4"},
                        {"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-5.4"}
                    ]
                },
                {
                    "name": "baidu/ernie-x1",
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "baidu/ernie-x1"}
                    ]
                }
            ]
        });

        let items = synthesize_detailed_models(&pm, &router, &ModelPolicyDto::default());
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["glm-5.4", "anthropic/claude-sonnet-4"]);
        assert!(
            !ids.contains(&"glm-bigmodel-coding/glm-5.4"),
            "single configured GLM provider must not duplicate into bare + qualified"
        );
        let glm = items.iter().find(|i| i.id == "glm-5.4").expect("glm-5.4");
        assert_eq!(glm.providers.len(), 1);
        assert_eq!(glm.providers[0].provider, "glm-bigmodel-coding");
    }

    #[test]
    fn effective_skills_enabled_tracks_builtin_and_disabled_external_plugin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = zenpie_x::dirs::Dirs::under(dir.path());
        dirs.ensure().expect("ensure dirs");
        let host = zenpie_agent::LocalHost::open_for_current_user_dirs(dirs).expect("open host");

        // Fresh install: disabled unless explicitly opted in.
        assert!(!super::effective_skills_enabled(false, &host));
        assert!(super::effective_skills_enabled(true, &host));

        // Explicit local enable flips effective state ON; explicit disable flips it OFF.
        host.set_builtin_skills_enabled(true).expect("enable");
        assert!(super::effective_skills_enabled(false, &host));
        host.set_builtin_skills_enabled(false).expect("disable");
        assert!(!super::effective_skills_enabled(false, &host));
    }

    #[test]
    fn safe_plugin_update_notice_summarizes_applied_and_high_risk_held_back() {
        use crate::plugins::{ApprovalDialogModel, BatchUpdateOutcome, PluginHost};
        use zenpie_api::{ApplyUpdateResult, CapabilityDiff, PluginUpdateDiff};

        let high_risk = ApprovalDialogModel::from_diff(
            PluginUpdateDiff {
                id: "skills-hub".into(),
                repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
                from_version: Some("1.0.0".into()),
                to_version: "1.1.0".into(),
                old_combined_sha256: Some("old".into()),
                new_combined_sha256: "new".into(),
                package_sha256: "pkg".into(),
                capabilities: serde_json::Value::Null,
                kind: "wasm".into(),
                kind_escalated: false,
                added: CapabilityDiff {
                    agent_paths: vec!["$HOME/.claude".into()],
                    ..CapabilityDiff::default()
                },
                requires_individual_confirmation: true,
            },
            PluginHost::Local,
        );

        let mixed = BatchUpdateOutcome {
            applied: vec![ApplyUpdateResult {
                applied: true,
                id: Some("provider-zenmux".into()),
                version: Some("1.0.2".into()),
                rolled_back: None,
                reason: None,
            }],
            needs_individual_review: vec![high_risk.clone()],
            failed: Vec::new(),
        };
        let auto_msg = format_safe_plugin_update_notice(&mixed, false).expect("auto notice");
        assert!(auto_msg.contains("已自动更新 1 个安全插件"));
        assert!(auto_msg.contains("provider-zenmux v1.0.2"));
        assert!(auto_msg.contains("高风险权限变更需手动确认"));

        let manual_msg = format_safe_plugin_update_notice(&mixed, true).expect("manual notice");
        assert!(manual_msg.contains("已更新 1 个安全插件"));
        assert!(manual_msg.contains("高风险权限变更需手动确认"));

        let only_high_risk = BatchUpdateOutcome {
            applied: Vec::new(),
            needs_individual_review: vec![high_risk],
            failed: Vec::new(),
        };
        let held_msg =
            format_safe_plugin_update_notice(&only_high_risk, false).expect("held back notice");
        assert!(held_msg.contains("1 个插件涉及高风险权限变更需手动确认"));

        let empty = BatchUpdateOutcome {
            applied: Vec::new(),
            needs_individual_review: Vec::new(),
            failed: Vec::new(),
        };
        assert!(format_safe_plugin_update_notice(&empty, false).is_none());
        assert!(
            format_safe_plugin_update_notice(&empty, true)
                .expect("manual empty notice")
                .contains("没有可一键更新的安全插件")
        );
    }

    #[tokio::test]
    async fn startup_retry_backoff_caps_delay_and_responds_to_restart_and_close() {
        assert_eq!(startup_retry_delay_secs(0), 1);
        assert_eq!(startup_retry_delay_secs(1), 1);
        assert_eq!(startup_retry_delay_secs(2), 2);
        assert_eq!(startup_retry_delay_secs(3), 3);
        assert_eq!(startup_retry_delay_secs(9), 3);

        let autostart_cfg = session_autostart_config(Path::new("zenpie-desktop.exe"));

        // `Command::RestartDaemon` triggers immediate retry instead of waiting for backoff.
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (upd_tx, mut upd_rx) = tokio::sync::mpsc::unbounded_channel();
        cmd_tx.send(Command::RestartDaemon).expect("send restart");
        let outcome = wait_startup_retry_backoff(
            std::time::Duration::from_secs(60),
            &mut cmd_rx,
            &upd_tx,
            &autostart_cfg,
        )
        .await;
        assert_eq!(outcome, StartupBackoffOutcome::RetryNow);
        assert!(matches!(
            upd_rx.try_recv(),
            Ok(Update::Notice(msg)) if msg.contains("重试启动")
        ));

        // `Command::CloseForTray` exits cleanly without hanging on backoff.
        cmd_tx.send(Command::CloseForTray).expect("send close");
        let outcome = wait_startup_retry_backoff(
            std::time::Duration::from_secs(60),
            &mut cmd_rx,
            &upd_tx,
            &autostart_cfg,
        )
        .await;
        assert_eq!(outcome, StartupBackoffOutcome::Exit);

        // Dropping update receiver exits cleanly.
        drop(upd_rx);
        let outcome = wait_startup_retry_backoff(
            std::time::Duration::from_secs(60),
            &mut cmd_rx,
            &upd_tx,
            &autostart_cfg,
        )
        .await;
        assert_eq!(outcome, StartupBackoffOutcome::Exit);
    }

    #[tokio::test]
    async fn live_agent_rows_populates_real_binary_detection_status() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = zenpie_x::dirs::Dirs::under(dir.path());
        dirs.ensure().expect("ensure dirs");

        let present_bin = if cfg!(windows) { "cmd" } else { "sh" };
        let manifest = |id: &str, name: &str, module: &str, binary: &str| {
            format!(
                r#"
schema_version = 1
id = "{id}"
name = "{name}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test agent"

[[modules]]
slot = "agent"
name = "{module}"
cardinality = "multi"

[capabilities]
probe_binaries = ["{binary}"]
"#
            )
        };

        for (id, name, module, binary) in [
            ("agent-present", "Present CLI", "present", present_bin),
            (
                "agent-missing",
                "Missing CLI",
                "missing",
                "zenpie-definitely-missing-cli-9999",
            ),
        ] {
            let pdir = dirs.plugins().join(id);
            std::fs::create_dir_all(&pdir).expect("mkdir plugin");
            std::fs::write(pdir.join("plugin.toml"), manifest(id, name, module, binary))
                .expect("write manifest");
        }

        let host =
            zenpie_agent::LocalHost::open_for_current_user_dirs(dirs.clone()).expect("open host");
        host.refresh().await.expect("refresh");
        for id in ["agent-present", "agent-missing"] {
            let sha = host
                .plugins()
                .into_iter()
                .find(|p| p.id == id)
                .and_then(|p| p.sha256)
                .expect("sha");
            host.confirm(id, &sha).await.expect("confirm");
            host.set_enabled(id, true).await.expect("enable");
        }

        let rows = super::live_agent_rows(&host, &dirs.config, &dirs.data);
        let present = rows
            .iter()
            .find(|r| r.plugin_id == "agent-present")
            .expect("present row");
        assert!(present.active);
        assert!(present.detected);
        assert!(present.binary_path.is_some());

        let missing = rows
            .iter()
            .find(|r| r.plugin_id == "agent-missing")
            .expect("missing row");
        assert!(missing.active);
        assert!(!missing.detected);
        assert!(missing.binary_path.is_none());

        assert_eq!(host.detected_agent_ids(), vec!["present"]);
    }
}
