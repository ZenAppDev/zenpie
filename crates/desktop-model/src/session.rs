mod agent_autosync;
#[cfg(test)]
mod autosync_tests;
mod commands;
mod commands_ops;
mod commands_sync;
mod models;
mod plugin_sync;
mod plugin_ui;
pub mod quota_cache;
mod remote;
#[cfg(test)]
mod remote_tests;
mod runtime_views;
mod sync_auto_install;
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
    AgentLaunchUiStatus, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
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
use crate::protocol_meta::{ProtocolCatalogMeta, ProtocolSnippetsMeta};
use crate::shell::CapabilityPlugin;
use crate::updater::UpdatePreferences;
use crate::win_install::InstallInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstanceConnectionState {
    #[default]
    Connecting,

    Running,

    SafeMode,

    Stopped,

    Disconnected,
}

impl InstanceConnectionState {
    pub fn status(self) -> crate::pages::Status {
        match self {
            Self::Running => crate::pages::Status::Ok,
            Self::SafeMode => crate::pages::Status::Warn,
            Self::Connecting | Self::Stopped => crate::pages::Status::Idle,
            Self::Disconnected => crate::pages::Status::Error,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::SafeMode => "运行受限",
            Self::Connecting => "连接中",
            Self::Stopped => "已停止",
            Self::Disconnected => "未连接",
        }
    }

    pub fn is_online(self) -> bool {
        matches!(self, Self::Running | Self::SafeMode)
    }

    pub fn from_safe_mode(safe_mode: bool) -> Self {
        if safe_mode {
            Self::SafeMode
        } else {
            Self::Running
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WorkspaceTarget {
    #[default]
    Local,
    Remote(String),
}

impl WorkspaceTarget {
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn remote_id(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Remote(id) => Some(id.as_str()),
        }
    }

    pub fn to_scope_key(&self) -> String {
        match self {
            Self::Local => "local".into(),
            Self::Remote(id) => format!("node:{id}"),
        }
    }

    pub fn from_scope_key(raw: &str) -> Self {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceServerSummary {
    pub id: String,
    pub name: String,
    pub zone: NetworkZone,
    pub env: Option<String>,
    pub inference_url: String,
    pub admin_url: Option<String>,

    pub manageable: bool,
    pub online: Option<bool>,
    pub latency_ms: Option<u64>,
    pub version: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProbeReport {
    pub admin_url: String,
    pub inference_url: String,
    pub version: String,
    pub instance_id: String,
    pub zone: NetworkZone,
    pub model_count: usize,
    pub latency_ms: u64,
}

#[derive(Clone)]
pub struct ConnectRemoteRequest {
    pub id: Option<String>,
    pub name: String,
    pub zone: NetworkZone,
    pub inference_url: String,
    pub admin_url: String,
    pub admin_key: String,
    pub api_key: Option<String>,
    pub allow_local_forwarding: bool,
    pub allow_insecure_http: bool,
    pub switch_immediately: bool,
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

#[derive(Clone)]
pub struct UpdateRemoteServerRequest {
    pub id: String,
    pub name: String,
    pub zone: Option<NetworkZone>,
    pub env: Option<String>,
    pub inference_url: String,
    pub admin_url: Option<String>,
    pub admin_key: Option<String>,
    pub api_key: Option<String>,
    pub proxy: Option<String>,
    pub enabled: bool,
    pub allow_insecure_http: bool,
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
pub struct LiveAgentRow {
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    pub active: bool,
    pub detected: bool,
    pub binary_path: Option<String>,
    pub last_snapshot: Option<String>,
    pub rules_support: AgentRulesSupport,
    pub private_state: AgentPrivateState,
    pub policy: AgentSyncPolicy,
    pub launch_status: Option<AgentLaunchUiStatus>,
}

#[derive(Debug, Clone)]
pub struct IssuedKeyBanner {
    pub kind: String,
    pub id: String,
    pub label: String,
    pub secret: String,
}

#[derive(Debug, Clone)]
pub struct LiveOverview {
    pub status: GatewayStatus,
    pub agent_count: usize,
    pub pool_count: usize,
    pub key_count: usize,
    pub healthy_keys: usize,
}

#[derive(Debug, Clone)]
pub struct OtaSnapshot {
    pub prefs: UpdatePreferences,
    pub state: UpdateState,
    pub topbar_hint: Option<String>,
    pub auto_disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentPreviewIntent {
    StartTakeover { policy: AgentSyncPolicy },

    SyncUpdate { policy: AgentSyncPolicy },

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
pub enum Command {
    SelectWorkspaceScope(WorkspaceTarget),

    RefreshWorkspaceServers,

    ProbeManagedServer {
        id: String,
    },

    ProbeRemoteServer {
        admin_url: String,
        admin_key: String,
    },

    ConnectRemoteServer(ConnectRemoteRequest),

    UpdateRemoteServer(UpdateRemoteServerRequest),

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

    EnsureProviderQuotasFresh,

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

    LoadTraceDetail {
        request_id: String,
    },

    LoadTracePreview {
        request_id: String,
        kind: Option<String>,
        item_name: Option<String>,
    },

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
    /// 组装指定 Agent 的就绪启动命令（含实时网关地址、专属密钥、参数与生效模型）并回传给 UI 写入剪贴板。
    CopyAgentLaunchCmd {
        plugin_id: String,
        effective_model: Option<String>,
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
pub enum Update {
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
    /// 后台已拼装好的终端启动命令，交由 UI 线程写入系统剪贴板（绝不在界面明文展示）。
    AgentLaunchCommandReady {
        display_name: String,
        command: String,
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

pub type SessionWakeSlot = std::sync::Arc<std::sync::RwLock<Option<cpui::Waker>>>;

pub fn notify_wake_slot(slot: &SessionWakeSlot) {
    if let Ok(guard) = slot.read()
        && let Some(waker) = guard.as_ref()
    {
        waker.wake();
    }
}

pub type UiBusyFlag = std::sync::Arc<std::sync::atomic::AtomicBool>;

pub fn connect_with_waker_and_ui_busy(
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
