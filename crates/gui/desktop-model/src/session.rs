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

pub use client::{HubStream, HubStreamEvent, PendingReply, SessionClient};

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_api::{
    AddPeerRequest, AdoptExternalSkillRequest, BudgetStatusDto, ExternalSkill, FlowMetricsDto,
    InFlightRequest, InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpServerInfo,
    McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkZone, NewKeyRequest, PeerInfo,
    PipelineConfig, PipelineStatus, PluginUiDescribe, PoolStatus, ProtocolConfig, ProtocolStatus,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderModelsResponse, ProviderQuotaEntry,
    ProviderQuotaResponse, ReflectedToolInfo, RouterConfigDto, RouterStatus,
    Status as GatewayStatus, StatusView, StorageStats, SyncConfigDto, SyncResolutionChoice,
    SyncStatus, SyncTestRequest, SyncTestResult, TraceDetailDto, TracePreviewDto,
    UpdateProviderCustomModelsRequest, UpdateProviderModelsSelectionRequest, UsageStatusDto,
    UsageSummaryDto, UsageSummaryQuery, UsageTracesQuery, WebSearchMode, WebSearchPolicyDto,
    ZoneProfile,
};
use zenpie_x::ota::{OtaStatus, ReleaseOffer, UpdateState};

pub use crate::agent_labels::{AgentCapabilities, AgentModelSupport};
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
pub use views::active_mcp_plugin_id;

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

#[derive(Debug, Clone)]
pub struct OtaSnapshot {
    pub prefs: UpdatePreferences,
    pub state: UpdateState,
    pub status: OtaStatus,
    pub topbar_hint: Option<String>,
    pub auto_disabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandScope {
    /// Desktop client / local OS operations: ALWAYS route to local disk or `rt.local_admin`,
    /// never `rt.admin` (even when a remote workspace is active).
    AppLocal,
    /// Workstation-host operations: ALWAYS fail closed when `!rt.active_workspace.is_local()`.
    LocalHostOnly,
    /// Active gateway context operations: route to `rt.admin`.
    ContextScoped,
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
        rel_path_hint: Option<String>,
        reply: Sender<Option<String>>,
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
    RefreshProviderQuotas,
    RefreshProviderQuota {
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
        reply: Sender<Result<PluginDrawerResponse, String>>,
    },
    LoadUsageSummary(UsageSummaryQuery),
    LoadUsageTraces(UsageTracesQuery),
    LoadUsageBudget {
        tz_offset_mins: Option<i32>,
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
    ProbeAgentPending {
        plugin_id: String,
        policy: AgentSyncPolicy,
        fingerprint: u64,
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
        authorize_response: serde_json::Value,
        reply: Sender<Result<Option<zenpie_api::ProbedLocalImport>, String>>,
    },
    StartOAuthLoopback {
        request: zenpie_api::OAuthLoopbackStartRequest,
        reply: Sender<crate::oauth_loopback::OAuthLoopbackEvent>,
    },
    CancelOAuthLoopback {
        session_id: String,
    },
    RefreshCliInstall,
    InstallCli,
    UninstallCli,
    #[cfg(target_os = "windows")]
    RecreateWindowsShortcuts,
    CloseForTray,
}

impl Command {
    /// Exhaustive 3-bucket locality scope classification for every `Command`.
    /// Adding a new command variant without declaring its scope is a compile error.
    pub fn scope(&self) -> CommandScope {
        match self {
            // Bucket 1: AppLocal — always local disk / rt.local_admin, never rt.admin.
            Self::SaveDesktopPrefs(_)
            | Self::SetAutostart(_)
            | Self::InstallCli
            | Self::UninstallCli
            | Self::RefreshCliInstall
            | Self::OpenLogsDir
            | Self::ClearLogs
            | Self::OtaCheck
            | Self::OtaDownload(_)
            | Self::OtaRestartAndApply
            | Self::CloseForTray => CommandScope::AppLocal,
            #[cfg(target_os = "windows")]
            Self::RecreateWindowsShortcuts => CommandScope::AppLocal,

            // Bucket 2: LocalHostOnly — always fail closed when active workspace is remote.
            Self::PreviewAgentChanges { .. }
            | Self::SaveAgentSyncPolicy { .. }
            | Self::ProbeAgentPending { .. }
            | Self::RollbackAgentSync { .. }
            | Self::CopyAgentLaunchCmd { .. }
            | Self::RedetectAgents
            | Self::ScanExternalSkills
            | Self::AdoptExternalSkill(_)
            | Self::ImportSkillFiles { .. }
            | Self::RemoveBrokenExternalLink(_)
            | Self::RemoveInvalidLocalSkill(_)
            | Self::DeleteExternalSkill { .. }
            | Self::ProbeLocalImport { .. }
            | Self::StartOAuthLoopback { .. }
            | Self::CancelOAuthLoopback { .. }
            | Self::RestartDaemon
            | Self::ShutdownDaemon => CommandScope::LocalHostOnly,

            // Hub delegates to the exhaustive `hub::Request::scope`.
            Self::Hub { request, .. } => request.scope(),

            // Bucket 3: ContextScoped — operates on active workspace (`rt.admin`).
            Self::SelectWorkspaceScope(_)
            | Self::RefreshWorkspaceServers
            | Self::ProbeManagedServer { .. }
            | Self::ProbeRemoteServer { .. }
            | Self::ConnectRemoteServer(_)
            | Self::UpdateRemoteServer(_)
            | Self::RemoveRemoteServer { .. }
            | Self::SaveMatrix(_)
            | Self::SaveMatrixBatch(_)
            | Self::RemoveMatrixEntry { .. }
            | Self::DeleteRemoteSkill { .. }
            | Self::ReadSkillMarkdown { .. }
            | Self::Settle { .. }
            | Self::RefreshProviderQuotas
            | Self::RefreshProviderQuota { .. }
            | Self::EnsureProviderQuotasFresh
            | Self::EnsureProviderModelsFresh
            | Self::SyncPlugins { .. }
            | Self::InstallRecommendedPlugins { .. }
            | Self::ApplySafePluginUpdates
            | Self::ClearCache
            | Self::PreviewUpdate { .. }
            | Self::PreviewInstall { .. }
            | Self::ConfirmApply { .. }
            | Self::Rollback { .. }
            | Self::RemovePlugin { .. }
            | Self::SetPluginEnabled { .. }
            | Self::SwitchExclusive { .. }
            | Self::SetPluginPinned { .. }
            | Self::SwitchPluginToRegistrySource { .. }
            | Self::ReloadPlugin { .. }
            | Self::ConfirmPlugin { .. }
            | Self::PluginAction { .. }
            | Self::LoadUsageSummary(_)
            | Self::LoadUsageTraces(_)
            | Self::LoadUsageBudget { .. }
            | Self::LoadTraceDetail { .. }
            | Self::LoadTracePreview { .. }
            | Self::ClearUsageHistory
            | Self::ProbePeer { .. }
            | Self::AddPeer(_)
            | Self::RemovePeer { .. }
            | Self::CreateApiKey(_)
            | Self::RemoveApiKey { .. }
            | Self::CreateAdminKey { .. }
            | Self::RemoveAdminKey { .. }
            | Self::AddZoneProfile(_)
            | Self::UpdateZoneProfile(_)
            | Self::RemoveZoneProfile { .. }
            | Self::SetPoolStrategy { .. }
            | Self::RemovePoolKey { .. }
            | Self::RefreshProviderModels { .. }
            | Self::TestMcpServer { .. }
            | Self::DeleteMcpServer { .. }
            | Self::SaveRouterSettings(_)
            | Self::SavePipeline(_)
            | Self::SaveProtocol(_)
            | Self::FlushObserver { .. }
            | Self::SaveGlobalRules { .. }
            | Self::SetUpdatePrefs(_)
            | Self::SyncFetch
            | Self::SyncPull { .. }
            | Self::SyncPush { .. }
            | Self::SyncResolve { .. }
            | Self::SyncUpdateConfig(_)
            | Self::SyncTestConnection { .. }
            | Self::SyncExportSnapshot { .. }
            | Self::SyncImportSnapshot { .. }
            | Self::SaveRouterConfig(_)
            | Self::UpdateProviderModelsSelection(_)
            | Self::UpdateProviderCustomModels(_)
            | Self::SetProviderProtocol(_)
            | Self::SaveModelPolicy(_)
            | Self::SetWebSearchMode(_)
            | Self::LoadNetworkConfig
            | Self::SaveNetworkConfig(_)
            | Self::TestNetworkProxy { .. }
            | Self::LoadLogFiles
            | Self::LoadLogTail { .. }
            | Self::LoadPluginUi(_)
            | Self::LoadMcpCuratedMeta(_)
            | Self::LoadSkillsCuratedMeta(_)
            | Self::LoadProtocolMeta { .. }
            | Self::LoadCustomProviderPresets(_)
            | Self::InvokePluginAction { .. }
            | Self::SkillsBatchInstall { .. } => CommandScope::ContextScoped,
        }
    }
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
        plugin_id: String,
        provider_id: String,
        loading: bool,
    },
    ProviderQuotaEntryUpdated(ProviderQuotaEntry),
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

pub fn connect_with_waker_and_ui_busy(
    wake_slot: SessionWakeSlot,
    ui_busy: UiBusyFlag,
) -> (UnboundedSender<Command>, UnboundedReceiver<Update>) {
    let (commands, requests) = unbounded_channel();
    let (raw_events, mut raw_rx) = unbounded_channel();
    let (events, updates) = unbounded_channel();
    let spawn_res = std::thread::Builder::new().name("zenpie-session".into()).stack_size(8 * 1024 * 1024).spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| {
            let (fwd_ev, fwd_wake, wrk_wake) = (events.clone(), wake_slot.clone(), wake_slot.clone());
            rt.block_on(async move {
                let forwarder = tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            _ = fwd_ev.closed() => break,
                            ev = raw_rx.recv() => match ev {
                                Some(u) => { if fwd_ev.send(u).is_err() { break; } notify_wake_slot(&fwd_wake); }
                                None => break,
                            }
                        }
                    }
                });
                let res = Box::pin(worker::run(requests, &raw_events, ui_busy, wrk_wake)).await;
                drop(raw_events);
                let _ = forwarder.await;
                res
            })
        });
        if let Err(msg) = result { let _ = events.send(Update::Error(msg)); notify_wake_slot(&wake_slot); }
        crate::tray_memory::collect_allocator_memory();
    });
    if let Err(err) = spawn_res {
        tracing::error!("failed to spawn zenpie-session thread: {err}");
    }
    (commands, updates)
}

pub fn connect_client_with_waker_and_ui_busy(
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
                        let res =
                            Box::pin(worker::run(requests, &raw_events, ui_busy, wrk_wake)).await;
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
