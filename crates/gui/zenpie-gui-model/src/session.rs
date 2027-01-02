mod client;
mod commands;
mod commands_ops;
mod commands_sync;
mod plugin_sync;
mod plugin_ui;
pub mod quota_cache;
mod remote;
mod runtime_views;
mod views;
mod worker;

pub use client::{HubStream, PendingReply, SessionClient};
pub use views::active_mcp_plugin_id;

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_api::{
    AddPeerRequest, AdoptExternalSkillRequest, BudgetStatusDto, CliInstallInfoDto, ExternalSkill,
    FlowMetricsDto, InFlightRequest, InferenceModelItem, KeySummary, LogEntry, LogFileInfo,
    McpServerInfo, McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkZone,
    NewKeyRequest, PeerInfo, PipelineConfig, PipelineStatus, PluginUiDescribe, PoolStatus,
    ProtocolConfig, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaEntry, ProviderQuotaResponse, ReflectedToolInfo,
    RouterConfigDto, RouterStatus, Status as GatewayStatus, StatusView, StorageStats,
    SyncConfigDto, SyncResolutionChoice, SyncStatus, SyncTestRequest, SyncTestResult,
    TraceDetailDto, TracePreviewDto, UpdateProviderCustomModelsRequest,
    UpdateProviderModelsSelectionRequest, UsageStatusDto, UsageSummaryDto, UsageSummaryQuery,
    UsageTracesQuery, WebSearchMode, WebSearchPolicyDto, ZoneProfile,
};
use zenpie_x::ota::{OtaStatus, ReleaseOffer, UpdateState};

pub use crate::agent_labels::AgentCapabilities;
use crate::agent_sync::{
    AgentLaunchUiStatus, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use crate::federation::TraceRow;
use crate::hub::CustomProviderPresetsMeta;
use crate::local_gateway::LocalGatewayAvailability;
use crate::matrix::MatrixRow;
use crate::matrix::catalog::McpCuratedCatalogMeta;
use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
use crate::oauth_loopback::{OAuthLoopbackEvent, OAuthLoopbackStartRequest};
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginDrawerRequest, PluginDrawerResponse,
    PluginHost, RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::protocol_meta::{ProtocolCatalogMeta, ProtocolSnippetsMeta};
use crate::shell::CapabilityPlugin;
use crate::updater::UpdatePreferences;

#[derive(Debug, Clone, Default)]
pub struct SessionStartOptions {
    pub gateway_bin: Option<PathBuf>,
    pub connect_url: Option<String>,
    pub connect_key: Option<String>,
    pub pairing_uri: Option<String>,
    pub no_local_gateway: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogSource {
    #[default]
    Gateway,
    Gui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstanceConnectionState {
    #[default]
    Connecting,
    Running,
    SafeMode,
    Stopped,
    Disconnected,
    NotInstalled,
}

impl InstanceConnectionState {
    pub fn status(self) -> crate::pages::Status {
        match self {
            Self::Running => crate::pages::Status::Ok,
            Self::SafeMode => crate::pages::Status::Warn,
            Self::Connecting | Self::Stopped | Self::NotInstalled => crate::pages::Status::Idle,
            Self::Disconnected => crate::pages::Status::Error,
        }
    }
    pub fn label(self) -> &'static str {
        use crate::i18n::{HostKey, host_t};
        match self {
            Self::Running => host_t(HostKey::ConnRunning),
            Self::SafeMode => host_t(HostKey::ConnSafeMode),
            Self::Connecting => host_t(HostKey::ConnConnecting),
            Self::Stopped => host_t(HostKey::ConnStopped),
            Self::Disconnected => host_t(HostKey::ConnDisconnected),
            Self::NotInstalled => host_t(HostKey::ConnNotInstalled),
        }
    }
    pub fn is_online(self) -> bool {
        matches!(self, Self::Running | Self::SafeMode)
    }
    pub fn is_not_installed(self) -> bool {
        matches!(self, Self::NotInstalled)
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
        let t = raw.trim();
        if t.is_empty() || t == "local" || t == "federation_all" {
            return Self::Local;
        }
        match t.strip_prefix("node:").map(str::trim) {
            Some("" | "local") => Self::Local,
            Some(id) => Self::Remote(id.into()),
            None => Self::Remote(t.into()),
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

#[derive(Debug, Clone, Default)]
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
    pub capabilities: AgentCapabilities,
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

#[derive(Debug, Clone, Default)]
pub struct OtaSnapshot {
    pub prefs: UpdatePreferences,
    pub state: UpdateState,
    pub status: OtaStatus,
    pub topbar_hint: Option<String>,
    pub auto_disabled: bool,
}

impl OtaSnapshot {
    pub fn has_pending_or_available(&self) -> bool {
        matches!(
            self.state,
            UpdateState::Available(_) | UpdateState::Ready(_)
        )
    }
}

/// Returned directly to the requesting view, never included in a UI snapshot.
#[derive(Debug, Default, serde::Serialize)]
pub struct TraceInspection {
    pub context: Option<zenpie_api::ContextBreakdownDto>,
    pub sections: Vec<zenpie_api::ContextPreviewSectionDto>,
}

#[derive(Debug)]
pub enum Command {
    SelectWorkspaceScope(WorkspaceTarget),
    RefreshWorkspaceServers,
    InstallLocalGateway,
    ConnectByPairingUri(String),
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
        reply: Sender<(bool, Result<crate::hub::Response, String>)>,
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
        reply: Sender<Option<String>>,
    },
    RefreshProviderQuotas,
    RefreshProviderQuota {
        node_id: Option<String>,
        plugin_id: String,
        provider_id: String,
    },
    EnsureProviderQuotasFresh,
    EnsureProviderModelsFresh,
    SyncPlugins {
        force: bool,
        mark_seen: bool,
    },
    InstallRecommendedPlugins {
        ids: Vec<String>,
    },
    ApplySafePluginUpdates,
    SaveDesktopPrefs(DesktopPrefs),
    ClearCache,
    ClearLogs(LogSource),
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
        reply: Sender<Result<PluginDrawerResponse, String>>,
    },
    LoadUsageSummary(UsageSummaryQuery),
    LoadUsageTraces(UsageTracesQuery),
    LoadUsageBudget {
        tz_offset_mins: Option<i32>,
    },
    RefreshLive,
    InspectTrace {
        request_id: String,
        image_id: Option<String>,
        reply: tokio::sync::oneshot::Sender<TraceInspection>,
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
    ProbeAgentPending {
        plugin_id: String,
        policy: AgentSyncPolicy,
        fingerprint: u64,
    },
    PreviewAgentChanges {
        plugin_id: String,
        policy: AgentSyncPolicy,
        applied: bool,
        reply:
            tokio::sync::oneshot::Sender<Result<zenpie_api::AgentPreviewChangesResponse, String>>,
    },
    Settle {
        reply: tokio::sync::oneshot::Sender<()>,
    },
    RollbackAgentSync {
        plugin_id: String,
        snapshot: String,
    },
    CopyAgentLaunchCmd {
        plugin_id: String,
    },
    RedetectAgents,
    SetAutostart(bool),
    SetUpdatePrefs(UpdatePreferences),
    OtaCheck,
    OtaCheckGui,
    OtaCheckGateway,
    OtaDownloadGui(ReleaseOffer),
    OtaDownloadGateway(ReleaseOffer),
    OtaRestartGui,
    OtaRestartGateway,
    OtaApplyBoth,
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
        reply: Sender<Result<SyncTestResult, String>>,
    },
    SyncExportSnapshot {
        include_secrets: bool,
        reply: Sender<Result<String, String>>,
    },
    SyncImportSnapshot {
        json: String,
        reply: Sender<Result<String, String>>,
    },
    SaveRouterConfig(RouterConfigDto),
    UpdateProviderModelsSelection(UpdateProviderModelsSelectionRequest),
    UpdateProviderCustomModels(UpdateProviderCustomModelsRequest),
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
    SetLogSource(LogSource),
    LoadLogFiles(LogSource),
    LoadLogTail {
        source: LogSource,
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
        payload: zenpie_x::json::Value,
    },
    ScanExternalSkills,
    UpdateSkillsSafe,
    AdoptExternalSkill(AdoptExternalSkillRequest),
    ImportSkillFiles {
        request: zenpie_api::ImportSkillFilesRequest,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    RemoveBrokenExternalLink(PathBuf),
    RemoveInvalidLocalSkill(PathBuf),
    DeleteExternalSkill {
        name: String,
        paths: Vec<PathBuf>,
    },
    SkillsBatchInstall {
        discovery_id: String,
        plugin: Option<String>,
        paths: Vec<String>,
        agents: Vec<String>,
        reply: Sender<Result<zenpie_api::SkillsBatchInstallResponse, String>>,
    },
    ProbeLocalImport {
        plugin_id: String,
        authorize_response: zenpie_x::json::Value,
        reply: Sender<Result<Option<zenpie_api::ProbedLocalImport>, String>>,
    },
    StartOAuthLoopback {
        request: OAuthLoopbackStartRequest,
        reply: Sender<OAuthLoopbackEvent>,
    },
    CancelOAuthLoopback {
        session_id: String,
    },
    RefreshCliInstall,
    InstallCli,
    UninstallCli,
    #[cfg(windows)]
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
    LocalGatewayAvailability(LocalGatewayAvailability),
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
    McpSettings(zenpie_x::json::Value),
    McpServerTested(McpServerTestResult),
    RouterSettings(zenpie_x::json::Value),
    RouterConfig(RouterConfigDto),
    RouterStatus(RouterStatus),
    ProviderStdSettings(zenpie_x::json::Value),
    ModelPolicy(ModelPolicyDto),
    WebSearchPolicy(WebSearchPolicyDto),
    DetailedModels(Vec<InferenceModelItem>),
    NetworkConfig(NetworkConfigDto),
    NetworkTesting(bool),
    NetworkTestResult(Result<zenpie_api::NetworkTestResultDto, String>),
    GatewayLogFiles(Vec<LogFileInfo>),
    GuiLogFiles(Vec<LogFileInfo>),
    LogTailLoading(bool),
    LogTail {
        source: LogSource,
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
        result: zenpie_x::json::Value,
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
    CliInstallInfo(CliInstallInfoDto),
    CliInstallBusy(bool),
    #[cfg(windows)]
    WindowsShortcuts(crate::win_shortcuts::WindowsShortcutsInfo),
    #[cfg(windows)]
    WindowsShortcutsBusy(bool),
    Peers(Vec<PeerInfo>),
    ApiKeys(Vec<KeySummary>),
    AdminKeys(Vec<KeySummary>),
    ZoneProfiles(Vec<ZoneProfile>),
    IssuedKey(IssuedKeyBanner),
    Logs(Vec<LogEntry>),
    Traces(Vec<TraceRow>),
    InFlightSnapshot {
        requested_at: std::time::Instant,
        items: Vec<InFlightRequest>,
    },
    RequestPhaseEvent(InFlightRequest),
    UsageStatus(UsageStatusDto),
    UsageSummary(UsageSummaryDto),
    UsageBudget(Option<BudgetStatusDto>),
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
    ProviderQuotaRefreshing {
        node_id: Option<String>,
        plugin_id: String,
        provider_id: String,
        loading: bool,
    },
    ProviderQuotaEntryUpdated(ProviderQuotaEntry),
    Pipeline(PipelineStatus),
    Protocol(ProtocolStatus),
    Autostart(bool),
    GuiOta(OtaSnapshot),
    GatewayOta(OtaSnapshot),
    QuitApp,
    Saved(MatrixRow),
    SavedBatch(Vec<MatrixRow>),
    LocalPlugins(LocalPluginsSnapshot),
    RemoteCatalog(RemoteCatalogSnapshot),
    CatalogIcons(std::collections::BTreeMap<String, String>),
    CatalogSyncing(bool),
    SafePluginUpdatesRunning(bool),
    SkillsUpdating(bool),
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
    AgentPendingChanges {
        plugin_id: String,
        fingerprint: u64,
        has_changes: bool,
    },
    AgentSynced {
        plugin_id: String,
        snapshot: String,
    },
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

pub type SessionWakeSlot =
    std::sync::Arc<std::sync::RwLock<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>>;
pub type UiBusyFlag = std::sync::Arc<std::sync::atomic::AtomicBool>;

pub fn notify_wake_slot(slot: &SessionWakeSlot) {
    if let Ok(guard) = slot.read()
        && let Some(waker) = guard.as_ref()
    {
        waker();
    }
}

pub fn connect_client_with_options(
    options: SessionStartOptions,
    wake_slot: SessionWakeSlot,
    ui_busy: UiBusyFlag,
) -> (SessionClient, std::sync::mpsc::Receiver<Update>) {
    let (commands, requests) = unbounded_channel();
    let (raw_events, mut raw_rx) = unbounded_channel();
    let (events, updates) = std::sync::mpsc::channel();
    let spawn_res = std::thread::Builder::new()
        .name("zenpie-session".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|rt| {
                    let (fwd_ev, fwd_wake, wrk_wake) =
                        (events.clone(), wake_slot.clone(), wake_slot.clone());
                    rt.block_on(async move {
                        let forwarder = tokio::spawn(async move {
                            while let Some(u) = raw_rx.recv().await {
                                if fwd_ev.send(u).is_err() {
                                    break;
                                }
                                notify_wake_slot(&fwd_wake);
                            }
                        });
                        let res = Box::pin(worker::run(
                            options,
                            requests,
                            &raw_events,
                            ui_busy,
                            wrk_wake,
                        ))
                        .await;
                        drop(raw_events);
                        let _ = forwarder.await;
                        res
                    })
                });
            if let Err(msg) = result {
                let _ = events.send(Update::Error(msg));
                notify_wake_slot(&wake_slot);
            }
            crate::tray_memory::collect_allocator_memory();
        });
    if let Err(err) = spawn_res {
        tracing::error!("failed to spawn zenpie-session thread: {err}");
    }
    (SessionClient::new(commands), updates)
}

pub fn connect_with_options_and_waker_and_ui_busy(
    options: SessionStartOptions,
    wake_slot: SessionWakeSlot,
    ui_busy: UiBusyFlag,
) -> (UnboundedSender<Command>, UnboundedReceiver<Update>) {
    let (commands, requests) = unbounded_channel();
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
                    let (fwd_ev, fwd_wake, wrk_wake) =
                        (events.clone(), wake_slot.clone(), wake_slot.clone());
                    let (raw_events, mut raw_rx) = unbounded_channel();
                    rt.block_on(async move {
                        let forwarder = tokio::spawn(async move {
                            while let Some(u) = raw_rx.recv().await {
                                if fwd_ev.send(u).is_err() {
                                    break;
                                }
                                notify_wake_slot(&fwd_wake);
                            }
                        });
                        let res = Box::pin(worker::run(
                            options,
                            requests,
                            &raw_events,
                            ui_busy,
                            wrk_wake,
                        ))
                        .await;
                        drop(raw_events);
                        let _ = forwarder.await;
                        res
                    })
                });
            if let Err(msg) = result {
                let _ = events.send(Update::Error(msg));
                notify_wake_slot(&wake_slot);
            }
            crate::tray_memory::collect_allocator_memory();
        });
    if let Err(err) = spawn_res {
        tracing::error!("failed to spawn zenpie-session thread: {err}");
    }
    (commands, updates)
}

pub fn connect_with_waker_and_ui_busy(
    wake_slot: SessionWakeSlot,
    ui_busy: UiBusyFlag,
) -> (UnboundedSender<Command>, UnboundedReceiver<Update>) {
    connect_with_options_and_waker_and_ui_busy(SessionStartOptions::default(), wake_slot, ui_busy)
}
