//! 窗口与本机/远程服务器宿主之间的异步通信。所有网络、OTA、自启和插件调用都在后台运行。

mod agent_autosync;
#[cfg(test)]
mod autosync_tests;
mod commands;
mod commands_ops;
mod commands_sync;
mod models;
mod plugin_sync;
mod plugin_ui;
pub(crate) mod quota_cache;
mod remote;
#[cfg(test)]
mod remote_tests;
mod runtime_views;
#[cfg(test)]
mod tests;
mod views;
mod worker;

use std::path::PathBuf;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::{AdoptExternalSkillRequest, ExternalSkill, FileChange, LoadedFileDiff, Preview};
use zenpie_api::{
    AddPeerRequest, FlowMetricsDto, InFlightRequest, InferenceModelItem, KeySummary, LogEntry,
    LogFileInfo, McpServerInfo, McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkZone,
    NewKeyRequest, PeerInfo, PipelineConfig, PipelineStatus, PluginUiDescribe, PoolStatus,
    ProtocolConfig, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaResponse, ReflectedToolInfo, RouterConfigDto,
    RouterStatus, Status as GatewayStatus, StatusView, StorageStats, SyncConfigDto,
    SyncResolutionChoice, SyncStatus, SyncTestRequest, SyncTestResult, TraceDetailDto,
    TracePreviewDto, UpdateProviderModelsSelectionRequest, UsageStatusDto, UsageSummaryDto,
    WebSearchMode, WebSearchPolicyDto, ZoneProfile,
};
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use crate::agent_sync::{
    AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use crate::cli_install::CliInstallInfo;
use crate::federation::TraceRow;
use crate::hub::CustomProviderPresetsMeta;
use crate::matrix::MatrixRow;
use crate::matrix::catalog::McpCuratedCatalogMeta;
use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginDrawerRequest, PluginDrawerResponse,
    PluginHost, RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::shell::CapabilityPlugin;
use crate::ui::protocol::{ProtocolCatalogMeta, ProtocolSnippetsMeta};
use crate::updater::UpdatePreferences;
use crate::win_install::InstallInfo;

/// 网关实例连接健康态（严格独立于瞬态操作反馈 `live.status` / `live.message`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum InstanceConnectionState {
    /// 正在启动或建立管理连接。
    #[default]
    Connecting,
    /// 实例在线且正常提供服务。
    Running,
    /// 实例在线但处于安全受限模式（`safe_mode == true`）。
    SafeMode,
    /// 用户已主动停止本机服务。
    Stopped,
    /// 实例启动失败或实时连接中断。
    Disconnected,
}

impl InstanceConnectionState {
    pub(crate) fn status(self) -> crate::pages::Status {
        match self {
            Self::Running => crate::pages::Status::Ok,
            Self::SafeMode => crate::pages::Status::Warn,
            Self::Connecting | Self::Stopped => crate::pages::Status::Idle,
            Self::Disconnected => crate::pages::Status::Error,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::SafeMode => "运行受限",
            Self::Connecting => "连接中",
            Self::Stopped => "已停止",
            Self::Disconnected => "未连接",
        }
    }

    pub(crate) fn is_online(self) -> bool {
        matches!(self, Self::Running | Self::SafeMode)
    }

    pub(crate) fn from_safe_mode(safe_mode: bool) -> Self {
        if safe_mode {
            Self::SafeMode
        } else {
            Self::Running
        }
    }
}

/// 桌面端当前操控的工作区目标：本机服务 vs 单台受管远程服务器。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum WorkspaceTarget {
    #[default]
    Local,
    Remote(String),
}

impl WorkspaceTarget {
    pub(crate) fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub(crate) fn remote_id(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Remote(id) => Some(id.as_str()),
        }
    }

    pub(crate) fn to_scope_key(&self) -> String {
        match self {
            Self::Local => "local".into(),
            Self::Remote(id) => format!("node:{id}"),
        }
    }

    pub(crate) fn from_scope_key(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "local" || trimmed == "federation_all" {
            return Self::Local;
        }
        if let Some(id) = trimmed.strip_prefix("node:") {
            let id = id.trim();
            if id.is_empty() || id == "local" {
                Self::Local
            } else {
                Self::Remote(id.to_string())
            }
        } else {
            Self::Remote(trimmed.to_string())
        }
    }
}

/// 顶栏工作区下拉列表中的单台远程服务器摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceServerSummary {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) zone: NetworkZone,
    pub(crate) env: Option<String>,
    pub(crate) inference_url: String,
    pub(crate) admin_url: Option<String>,
    /// 是否已配置管理密钥（`true` = 可直接切换工作区管理；`false` = 仅调用只读）。
    pub(crate) manageable: bool,
    pub(crate) online: Option<bool>,
    pub(crate) latency_ms: Option<u64>,
    pub(crate) version: Option<String>,
    pub(crate) last_error: Option<String>,
}

/// 「连接远程服务器」弹窗的管理接口探活结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteProbeReport {
    pub(crate) admin_url: String,
    pub(crate) inference_url: String,
    pub(crate) version: String,
    pub(crate) instance_id: String,
    pub(crate) zone: NetworkZone,
    pub(crate) model_count: usize,
    pub(crate) latency_ms: u64,
}

/// 「连接远程服务器」保存并连接请求（自定义 `Debug` 避免明文密钥写入日志）。
#[derive(Clone)]
pub(crate) struct ConnectRemoteRequest {
    pub(crate) id: Option<String>,
    pub(crate) name: String,
    pub(crate) zone: NetworkZone,
    pub(crate) inference_url: String,
    pub(crate) admin_url: String,
    pub(crate) admin_key: String,
    pub(crate) api_key: Option<String>,
    pub(crate) allow_local_forwarding: bool,
    pub(crate) allow_insecure_http: bool,
    pub(crate) switch_immediately: bool,
}

impl std::fmt::Debug for ConnectRemoteRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectRemoteRequest")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("zone", &self.zone)
            .field("inference_url", &self.inference_url)
            .field("admin_url", &self.admin_url)
            .field("admin_key", &"<redacted>")
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("allow_local_forwarding", &self.allow_local_forwarding)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("switch_immediately", &self.switch_immediately)
            .finish()
    }
}

/// 「编辑远程服务器」保存请求（同步更新 `.zenpie/data/desktop-nodes.json` 与本地服务转发节点，自定义 `Debug` 隐藏密钥）。
#[derive(Clone)]
pub(crate) struct UpdateRemoteServerRequest {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) zone: Option<NetworkZone>,
    pub(crate) env: Option<String>,
    pub(crate) inference_url: String,
    pub(crate) admin_url: Option<String>,
    pub(crate) admin_key: Option<String>,
    pub(crate) api_key: Option<String>,
    pub(crate) proxy: Option<String>,
    pub(crate) enabled: bool,
    pub(crate) allow_insecure_http: bool,
}

impl std::fmt::Debug for UpdateRemoteServerRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateRemoteServerRequest")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("zone", &self.zone)
            .field("env", &self.env)
            .field("inference_url", &self.inference_url)
            .field("admin_url", &self.admin_url)
            .field("admin_key", &self.admin_key.as_ref().map(|_| "<redacted>"))
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("proxy", &self.proxy)
            .field("enabled", &self.enabled)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LiveAgentRow {
    pub(crate) plugin_id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) active: bool,
    pub(crate) detected: bool,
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

#[derive(Debug, Clone)]
pub(crate) struct LiveOverview {
    pub(crate) status: GatewayStatus,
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

/// AI 工具预览抽屉的操作意图（决定抽屉标题、确认按钮文案及落盘后的策略持久化）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentPreviewIntent {
    /// 开始接管：确认落盘后将 `policy`（`Merge` 或 `FullTakeover`）持久化为已接管状态。
    StartTakeover { policy: AgentSyncPolicy },
    /// 常规同步预览：已接管状态下的待写入变更确认。
    SyncUpdate { policy: AgentSyncPolicy },
    /// 停止接管：确认落盘（清理 ZenPie 写入并还原覆盖前基线）后切回未接管（`Private`）。
    StopTakeover,
}

impl Default for AgentPreviewIntent {
    fn default() -> Self {
        Self::SyncUpdate {
            policy: AgentSyncPolicy::default(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Command {
    /// 切换顶栏工作区目标（`本机` vs 已保存的受管 `远程服务器`）。
    SelectWorkspaceScope(WorkspaceTarget),
    /// 刷新顶栏远程服务器列表与后台连通延迟探测。
    RefreshWorkspaceServers,
    /// 测试单台已保存的桌面端受管远程服务器连通性（用于无上游转发节点的服务器）。
    ProbeManagedServer {
        id: String,
    },
    /// 测试远程服务器管理接口地址与管理密钥。
    ProbeRemoteServer {
        admin_url: String,
        admin_key: String,
    },
    /// 保存远程服务器管理密钥至 `.zenpie/data/desktop-nodes.json`（`0600`），按需配置本机直接转发，并可立即切换过去。
    ConnectRemoteServer(ConnectRemoteRequest),
    /// 更新远程服务器配置（同时同步 `.zenpie/data/desktop-nodes.json` 与本地服务上游节点）。
    UpdateRemoteServer(UpdateRemoteServerRequest),
    /// 从桌面端 `.zenpie/data/desktop-nodes.json` 移除远程服务器记录及管理密钥。
    RemoveRemoteServer {
        id: String,
    },
    Hub {
        request: Box<crate::hub::Request>,
        reply: crate::hub::Reply,
    },
    SaveMatrix(MatrixRow),
    SaveMatrixBatch(Vec<MatrixRow>),
    RemoveMatrixEntry {
        capability: crate::matrix::Capability,
        entry_id: String,
    },
    DeleteRemoteSkill {
        id: String,
    },
    ReadSkillMarkdown {
        skill_id: String,
        rel_path_hint: Option<String>,
        reply: tokio::sync::oneshot::Sender<Option<String>>,
    },
    RefreshProviderQuotas,
    /// 按 60 秒缓存策略确保配额数据新鲜（缓存未过期时不触发上游刷新）。
    EnsureProviderQuotasFresh,
    /// 按网关 SWR 策略确保供应商模型目录与模型能力目录新鲜（桌面端 30 秒防抖 + 单飞去重，全量新鲜时零上游请求）。
    EnsureProviderModelsFresh,
    SyncPlugins {
        force: bool,
        mark_seen: bool,
    },
    ApplySafePluginUpdates,
    SaveDesktopPrefs(DesktopPrefs),
    ClearCache,
    ClearLogs,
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
        /// 首次安装时是否在落盘后立即启用（`true` = 安装并启用，`false` = 仅安装；更新时忽略）。
        enable_after_install: bool,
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
    /// 读取单条请求的完整追踪详情（含 8 分区上下文构成）。
    LoadTraceDetail {
        request_id: String,
    },
    /// 按需读取单条请求的脱敏提示词预览片段。
    LoadTracePreview {
        request_id: String,
        kind: Option<String>,
        item_name: Option<String>,
    },
    /// 清空用量记录插件中的历史汇总与追踪记录。
    ClearUsageHistory,
    ProbePeer {
        id: String,
    },
    AddPeer(AddPeerRequest),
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
    RefreshProviderModels {
        plugin_id: Option<String>,
        provider_id: Option<String>,
        sync_routes: bool,
    },
    TestMcpServer {
        id: String,
    },
    DeleteMcpServer {
        id: String,
    },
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
    ProbeAgentPending {
        plugin_id: String,
        policy: AgentSyncPolicy,
        fingerprint: u64,
    },
    PlanAgentUnsync {
        plugin_id: String,
    },
    /// 按需加载预览抽屉中单条磁盘技能文件的前后文本 Diff。
    LoadAgentPreviewFileDiff {
        digest: String,
        change: FileChange,
    },
    ApplyAgentSync {
        plugin_id: String,
        preview: Preview,
        intent: AgentPreviewIntent,
    },
    RollbackAgentSync {
        plugin_id: String,
        snapshot: String,
    },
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
    SyncTestConnection {
        request: SyncTestRequest,
        reply: tokio::sync::oneshot::Sender<Result<SyncTestResult, String>>,
    },
    SyncExportSnapshot {
        include_secrets: bool,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
    SyncImportSnapshot {
        json: String,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
    SaveRouterConfig(RouterConfigDto),
    UpdateProviderModelsSelection(UpdateProviderModelsSelectionRequest),
    SetProviderProtocol(zenpie_api::UpdateProviderProtocolRequest),
    SaveModelPolicy(ModelPolicyDto),
    SetWebSearchMode(WebSearchMode),
    LoadNetworkConfig,
    SaveNetworkConfig(NetworkConfigDto),
    TestNetworkProxy {
        config: Option<NetworkConfigDto>,
        test_url: Option<String>,
        target: Option<zenpie_api::ProxyTargetDto>,
        proxy_url: Option<String>,
    },
    LoadLogFiles,
    LoadLogTail {
        file: String,
        lines: usize,
    },
    OpenLogsDir,
    LoadPluginUi(String),
    LoadMcpCuratedMeta(String),
    LoadSkillsCuratedMeta(String),
    LoadProtocolMeta {
        plugin_id: String,
        base_url: String,
    },
    LoadCustomProviderPresets(String),
    InvokePluginAction {
        plugin_id: String,
        action_id: String,
        payload: serde_json::Value,
    },
    ScanExternalSkills,
    AdoptExternalSkill(AdoptExternalSkillRequest),
    RemoveBrokenExternalLink(PathBuf),
    RemoveInvalidLocalSkill(PathBuf),
    DeleteExternalSkill {
        name: String,
        paths: Vec<PathBuf>,
    },
    RefreshCliInstall,
    InstallCli,
    UninstallCli,
    #[cfg(target_os = "windows")]
    RecreateWindowsShortcuts,
    CloseForTray,
}

#[derive(Debug)]
pub(crate) enum Update {
    WorkspaceState {
        active: WorkspaceTarget,
        local_inference_url: String,
        servers: Vec<WorkspaceServerSummary>,
    },
    LocalServiceState {
        state: InstanceConnectionState,
        version: Option<String>,
    },
    ActiveConnectionLost,
    RemoteProbeTesting(bool),
    RemoteProbeResult(Result<RemoteProbeReport, String>),
    RemoteServerProbing {
        id: String,
        testing: bool,
    },
    RemoteConnectBusy(bool),
    RemoteConnectResult(Result<String, String>),
    Snapshot(
        Vec<CapabilityPlugin>,
        Vec<MatrixRow>,
        Vec<String>,
        Vec<ReflectedToolInfo>,
    ),
    Overview(LiveOverview),
    KeyPools(Vec<PoolStatus>),
    Providers(Vec<ProviderDescriptorInfo>),
    ProviderCapabilities(Vec<ProviderCapabilityInfo>),
    ProviderModels(ProviderModelsResponse),
    ProviderModelsRefreshing(bool),
    McpServers(Vec<McpServerInfo>),
    ReflectedTools(Vec<ReflectedToolInfo>),
    McpSettings(serde_json::Value),
    McpServerTested(McpServerTestResult),
    RouterSettings(serde_json::Value),
    RouterConfig(RouterConfigDto),
    RouterStatus(RouterStatus),
    ProviderStdSettings(serde_json::Value),
    ModelPolicy(ModelPolicyDto),
    WebSearchPolicy(WebSearchPolicyDto),
    DetailedModels(Vec<InferenceModelItem>),
    NetworkConfig(NetworkConfigDto),
    NetworkTesting(bool),
    NetworkTestResult(Result<zenpie_api::NetworkTestResultDto, String>),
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
    PluginActionRunning {
        plugin_id: String,
        action_id: Option<String>,
    },
    PluginActionResult {
        plugin_id: String,
        action_id: String,
        result: serde_json::Value,
    },
    McpCuratedMeta {
        plugin_id: Option<String>,
        meta: McpCuratedCatalogMeta,
    },
    SkillsCuratedMeta {
        plugin_id: Option<String>,
        meta: SkillsCuratedCatalogMeta,
    },
    ProtocolMeta {
        plugin_id: Option<String>,
        catalog: Option<ProtocolCatalogMeta>,
        snippets: Option<ProtocolSnippetsMeta>,
    },
    CustomProviderPresets {
        plugin_id: Option<String>,
        meta: Option<CustomProviderPresetsMeta>,
    },
    InstallInfo(InstallInfo),
    CliInstallInfo(CliInstallInfo),
    CliInstallBusy(bool),
    Peers(Vec<PeerInfo>),
    ApiKeys(Vec<KeySummary>),
    AdminKeys(Vec<KeySummary>),
    ZoneProfiles(Vec<ZoneProfile>),
    IssuedKey(IssuedKeyBanner),
    Logs(Vec<LogEntry>),
    Traces(Vec<TraceRow>),
    InFlightSnapshot(Vec<InFlightRequest>),
    RequestPhaseEvent(InFlightRequest),
    UsageStatus(UsageStatusDto),
    UsageSummary(UsageSummaryDto),
    FlowMetrics(FlowMetricsDto),
    TraceDetail {
        request_id: String,
        result: Result<Box<TraceDetailDto>, String>,
    },
    TracePreview {
        request_id: String,
        result: Result<TracePreviewDto, String>,
    },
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
    CatalogIcons(std::collections::BTreeMap<String, String>),
    CatalogSyncing(bool),
    SafePluginUpdatesRunning(bool),
    PluginUpdating {
        plugin_id: String,
        updating: bool,
    },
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
        intent: AgentPreviewIntent,
    },
    AgentPreviewFileDiff {
        digest: String,
        path: String,
        result: Result<LoadedFileDiff, String>,
    },
    AgentPendingChanges {
        plugin_id: String,
        fingerprint: u64,
        has_changes: bool,
    },
    AgentSynced {
        plugin_id: String,
        snapshot: String,
    },
    ExternalSkills(Vec<ExternalSkill>),
    ExternalSkillsLoading(bool),
    SseConnected(bool),
    ProviderPluginInstalled {
        plugin_id: String,
    },
    Notice(String),
    Error(String),
}

/// 共享给后台会话转发协程的 CPUI 唤醒槽位；窗口启动后由 `App::update` 注入 `cpui::Waker`。
pub(crate) type SessionWakeSlot = std::sync::Arc<std::sync::RwLock<Option<cpui::Waker>>>;

pub(super) fn notify_wake_slot(slot: &SessionWakeSlot) {
    if let Ok(guard) = slot.read()
        && let Some(waker) = guard.as_ref()
    {
        waker.wake();
    }
}

/// 共享给后台会话的界面忙碌标志（存在打开的弹窗/抽屉或未保存编辑时阻止空闲自动重启）。
pub(crate) type UiBusyFlag = std::sync::Arc<std::sync::atomic::AtomicBool>;

pub(crate) fn connect_with_waker_and_ui_busy(
    wake_slot: SessionWakeSlot,
    ui_busy: UiBusyFlag,
) -> (UnboundedSender<Command>, UnboundedReceiver<Update>) {
    let (commands, requests) = unbounded_channel();
    let (raw_events, mut raw_rx) = unbounded_channel();
    let (events, updates) = unbounded_channel();
    let spawn_res = std::thread::Builder::new()
        .name("zenpie-session".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|rt| {
                    let forwarder_events = events.clone();
                    let forwarder_wake = wake_slot.clone();
                    let worker_wake = wake_slot.clone();
                    rt.block_on(async move {
                        let forwarder = tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    _ = forwarder_events.closed() => break,
                                    ev = raw_rx.recv() => match ev {
                                        Some(update) => {
                                            if forwarder_events.send(update).is_err() {
                                                break;
                                            }
                                            notify_wake_slot(&forwarder_wake);
                                        }
                                        None => break,
                                    }
                                }
                            }
                        });
                        let res =
                            Box::pin(worker::run(requests, &raw_events, ui_busy, worker_wake))
                                .await;
                        drop(raw_events);
                        let _ = forwarder.await;
                        res
                    })
                });
            if let Err(message) = result {
                let _ = events.send(Update::Error(message));
                notify_wake_slot(&wake_slot);
            }
            crate::tray_memory::collect_allocator_memory();
        });
    if let Err(err) = spawn_res {
        tracing::error!("failed to spawn zenpie-session thread: {err}");
    }
    (commands, updates)
}
