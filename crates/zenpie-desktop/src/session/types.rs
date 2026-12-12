use std::collections::BTreeSet;

use zenpie_agent::Preview;
use zenpie_api::{
    AddPeerRequest, InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpConfigDto,
    McpServerInfo, McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto,
    NewKeyRequest, PeerInfo, PipelineConfig, PipelineStatus, PluginUiDescribe, PoolStatus,
    ProtocolConfig, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaResponse, RouterConfigDto, SearchConfigDto, SourceInfo,
    Status as GatewayStatus, StatusView, StorageStats, SyncConfigDto, SyncResolutionChoice,
    SyncStatus, UpdatePeerRequest, UpdateProviderModelsSelectionRequest, WebSearchPolicyDto,
    ZoneProfile,
};
use zenpie_x::ota::{OtaError, PreparedUpdate, ReleaseOffer, UpdateState};

use crate::agent_sync::{
    AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use crate::federation::TraceRow;
use crate::matrix::MatrixRow;
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginDrawerRequest, PluginDrawerResponse,
    PluginHost, RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::shell::CapabilityPlugin;
use crate::updater::UpdatePreferences;
use crate::win_install::InstallInfo;

#[derive(Debug, Clone)]
pub(crate) struct LiveAgentRow {
    pub(crate) plugin_id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) active: bool,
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
    /// 响应式 Hub 请求：直接将流式与终态结果经 `Update::HubOutcome` 回传给 `DesktopStore`。
    HubRequest {
        tag: String,
        request: Box<crate::hub::Request>,
    },
    /// 用户显式触发本机 Agent 目录只读探测：发现后默认初始化为 `Private`（不接管）并持久化 `agents_probed = true`。
    ProbeLocalAgents,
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
    /// 保存桌面端 UI 持久化配置（`config/desktop.json`）。
    SaveDesktopPrefs(DesktopPrefs),
    /// 清理可重建缓存（仅清空 `cache/`，保留 `config/`、`data/`、`state/`）。
    ClearCache,
    PreviewUpdate {
        id: String,
        host: PluginHost,
    },
    PreviewInstall {
        request_id: u64,
        id: String,
        source: Option<String>,
        host: PluginHost,
    },
    ConfirmApply {
        dialog: ApprovalDialogModel,
        confirmed_sha256: String,
        enable_after_install: bool,
    },
    /// 删除指定远程节点上的技能。
    DeleteRemoteNodeSkill {
        node_id: String,
        skill_id: String,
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
    /// 拉取所有已配置插件索引订阅源。
    LoadPluginSources,
    /// 添加自定义插件索引订阅源并触发一次目录同步。
    AddPluginSource {
        id: String,
        repository: String,
        index_url: Option<String>,
    },
    /// 移除非官方内置的插件索引订阅源。
    RemovePluginSource {
        id: String,
    },
    /// 从无 `registry.json` 的 GitHub 单插件仓库暂存预览权限与 SHA-256（Stage 0）。
    PreviewInstallPluginRepo {
        repository: String,
    },
    /// 批量安全更新所有「无权限扩张且未升格原生架构」的已装插件。
    BatchSafeUpdatePlugins,
    ProbePeer {
        id: String,
    },
    /// 粘贴 `zenpie://connect?...` 一键配对远程服务器并纳入本机转发节点。
    PairRemoteUri(String),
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
    /// 带外部漂移（Drift）策略的同步预览：支持按路径跳过或覆盖已手改的受管文件。
    PlanAgentSyncWithDrift {
        plugin_id: String,
        policy: AgentSyncPolicy,
        skip_paths: BTreeSet<String>,
        overwrite_paths: BTreeSet<String>,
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
    SetAutostart(bool),
    SetUpdatePrefs(UpdatePreferences),
    SetUpdateChannel(zenpie_x::ota::UpdateChannel),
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
    /// 响应式导出跨设备 JSON 快照（结果经 `Update::SyncSnapshotExported` 返回）。
    SyncExportSnapshotAsync {
        include_secrets: bool,
    },
    /// 响应式导入跨设备 JSON 快照（结果经 `Update::SyncSnapshotImported` 返回）。
    SyncImportSnapshotAsync {
        json: String,
    },
    /// Enable or disable the built-in MCP Hub (`PUT /api/v1/mcp/config`).
    SetMcpEnabled(bool),
    /// Enable or disable the built-in Skills Hub (`PUT /api/v1/skills/config` + `LocalHost`).
    SetSkillsEnabled(bool),
    /// Save built-in WebSearch/Fetch source configuration (`PUT /api/v1/mcp/search`).
    SaveMcpSearch(SearchConfigDto),
    /// Save global and per-provider inference WebSearch policy (`PUT /api/v1/web-search/policy`).
    SaveWebSearchPolicy(WebSearchPolicyDto),
    /// Save built-in Router configuration (`PUT /api/v1/router`).
    SaveRouterConfig(RouterConfigDto),
    /// Update per-provider enabled/disabled model selection (`PUT /api/v1/providers/models/selection`).
    UpdateProviderModelsSelection(UpdateProviderModelsSelectionRequest),
    /// Save global and per-agent context cap & reasoning effort policy (`PUT /api/v1/models/policy`).
    SaveModelPolicy(ModelPolicyDto),
    /// Reload live network/proxy configuration and effective proxy summary (`GET /api/v1/network`).
    LoadNetworkConfig,
    /// Save network/proxy configuration (`PUT /api/v1/network`) and refresh Desktop OTA HTTP client.
    SaveNetworkConfig(NetworkConfigDto),
    /// Probe connectivity through the provided or saved proxy config (`POST /api/v1/network/test`).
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
    OpenLogsDir,
    /// Load a third-party plugin's `zenpie-decl 1.1` describe + render-view payloads.
    LoadPluginUi(String),
    /// Invoke a declared `zenpie-decl 1.1` action on a gateway or local plugin.
    InvokePluginAction {
        plugin_id: String,
        action_id: String,
        payload: serde_json::Value,
    },
    /// Recreate Windows Desktop & Start Menu shortcuts pointing to `~/.zenpie/bin/zenpie-desktop.exe`.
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
    WebSearchPolicy(WebSearchPolicyDto),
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
    #[cfg_attr(
        all(not(windows), not(test)),
        expect(
            dead_code,
            reason = "Update::InstallInfo is constructed under #[cfg(windows)] in production builds and in cross-platform UI tests"
        )
    )]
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
    PluginSources(Vec<SourceInfo>),
    CatalogSyncing(bool),
    Storage(StorageStats),
    Sync(SyncStatus),
    GeneratedSyncKey(String),
    DesktopPrefs(DesktopPrefs),
    Approval(ApprovalDialogModel),
    InstallPreviewReady {
        request_id: u64,
        dialog: ApprovalDialogModel,
    },
    InstallPreviewFailed {
        request_id: u64,
        error: String,
    },
    Agents(Vec<LiveAgentRow>),
    GlobalRules(GlobalRulesSnapshot),
    AgentPreview {
        plugin_id: String,
        preview: Preview,
    },
    /// 同步预览或写入阶段检测到受管文件被外部手改（Drift），交由用户逐文件决策。
    AgentSyncDrift {
        plugin_id: String,
        path: String,
        message: String,
    },
    AgentSynced {
        plugin_id: String,
        snapshot: String,
    },
    /// 响应式 Hub 请求结果（MCP 注册表/导入、OAuth、Skills 检索与审阅、自定义供应商等）。
    HubOutcome {
        tag: String,
        done: bool,
        result: Result<crate::hub::Response, String>,
    },
    /// 跨设备配置快照 JSON 导出结果。
    SyncSnapshotExported(Result<String, String>),
    /// 跨设备配置快照 JSON 导入结果。
    SyncSnapshotImported(Result<String, String>),
    /// 同步或清理 Zed 系统钥匙串里的 `ZenPie` API Key（供 Zed Agent 面板认证并显示模型）。
    ZedCredentials(ZedCredentialUpdate),
    /// 后台自动同步单个已接入 Agent 成功落盘后的基线回执（不关闭手动 Diff 弹窗）。
    AgentAutoSynced {
        agent_id: String,
        last_snapshot: Option<String>,
    },
    /// 远程节点技能删除成功后的权威回执。
    RemoteNodeSkillDeleted {
        node_id: String,
        skill_id: String,
    },
    /// 后端 SSE 实时事件流连接状态变化（`true` = 已建立实时推送，`false` = 断开/自动重连中）。
    SseConnected(bool),
    Notice(String),
    Error(String),
}

pub(super) enum OtaBgEvent {
    Checked {
        manual: bool,
        generation: u64,
        result: Result<Option<ReleaseOffer>, OtaError>,
    },
    Staged {
        manual: bool,
        generation: u64,
        version: String,
        result: Result<PreparedUpdate, OtaError>,
    },
}

/// 后端 SSE 事件到本地视图刷新动作的纯分类映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SseAction {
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

pub(super) fn classify_sse_event(event: &str) -> SseAction {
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
