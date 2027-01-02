pub mod helpers;
pub mod preview_fixture;
pub mod usage_state;

pub use helpers::{
    ApprovalLoadingContext, ApprovalModalState, OTA_CHECKING_MESSAGE, OTA_DOWNLOADING_MESSAGE,
    PaletteAction, PaletteItem, RowKey, TOAST_AUTO_DISMISS, apply_ota_update, compact_host_port,
    filter_palette_items, format_bytes, format_synced_ago, initial_cli_install_info,
    pipeline_status_to_config, recover_startup_connection_status, row_key,
};

use std::collections::{HashMap, HashSet};

use zenpie_api::{
    CliInstallInfoDto, GatewayCapabilities, InferenceModelItem, KeySummary, LogEntry, LogFileInfo,
    McpServerInfo, McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto,
    PeerInfo, PipelineStatus, PluginUiDescribe, PoolStatus, ProtocolStatus, ProviderCapabilityInfo,
    ProviderDescriptorInfo, ProviderModelsResponse, ProviderQuotaResponse, ReflectedToolInfo,
    RouterConfigDto, RouterStatus, StatusView, StorageStats, SyncStatus, WebSearchPolicyDto,
    ZoneProfile,
};

use crate::agent_sync::GlobalRulesSnapshot;
use crate::federation::TraceRow;
use crate::hub::CustomProviderPresetsMeta;
use crate::i18n::{HostKey, host_f, host_t};
use crate::local_gateway::LocalGatewayAvailability;
use crate::matrix::MatrixRow;
use crate::matrix::catalog::McpCuratedCatalogMeta;
use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
use crate::pages::Status;
use crate::plugins::{LocalPluginsSnapshot, RemoteCatalogSnapshot, RemoveConfirmModel};
use crate::prefs::DesktopPrefs;
use crate::protocol_meta::{ProtocolCatalogMeta, ProtocolSnippetsMeta};
use crate::session::{
    Command, InstanceConnectionState, IssuedKeyBanner, LiveAgentRow, LiveOverview, LogSource,
    OtaSnapshot, RemoteProbeReport, SessionClient, Update, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{CapabilityPlugin, PageId, PluginCategory, PluginSection};

#[derive(Debug)]
pub struct LiveMatrix {
    pub tx: SessionClient,
    pub active_workspace: WorkspaceTarget,
    pub local_gateway: LocalGatewayAvailability,
    pub gateway_capabilities: GatewayCapabilities,
    pub local_inference_url: String,
    pub local_connection: InstanceConnectionState,
    pub local_version: Option<String>,
    pub remote_connection: InstanceConnectionState,
    pub workspace_servers: Vec<WorkspaceServerSummary>,
    pub remote_probe_testing: bool,
    pub remote_probe_result: Option<Result<RemoteProbeReport, String>>,
    pub probing_servers: HashSet<String>,
    pub remote_connect_busy: bool,
    pub remote_connect_result: Option<Result<String, String>>,
    pub rows: Vec<MatrixRow>,
    pub agents: Vec<String>,
    pub selected: HashMap<String, String>,
    pub drafts: HashMap<RowKey, MatrixRow>,
    pub overview: Option<LiveOverview>,
    pub keypools: Vec<PoolStatus>,
    pub providers: Vec<ProviderDescriptorInfo>,
    pub provider_capabilities: Vec<ProviderCapabilityInfo>,
    pub provider_models: ProviderModelsResponse,
    pub model_policy: ModelPolicyDto,
    pub web_search_policy: WebSearchPolicyDto,
    pub detailed_models: Vec<InferenceModelItem>,
    pub provider_models_refreshing: bool,
    pub models_tab: usize,
    pub mcp_servers: Vec<McpServerInfo>,
    pub reflected_tools: Vec<ReflectedToolInfo>,
    pub mcp_settings: zenpie_x::json::Value,
    pub mcp_test_results: HashMap<String, McpServerTestResult>,
    pub pending_delete_mcp: Option<String>,
    pub router_settings: zenpie_x::json::Value,
    pub router_config: RouterConfigDto,
    pub router_status: Option<RouterStatus>,
    pub provider_std_settings: zenpie_x::json::Value,
    pub peers: Vec<PeerInfo>,
    pub api_keys: Vec<KeySummary>,
    pub admin_keys: Vec<KeySummary>,
    pub zone_profiles: Vec<ZoneProfile>,
    pub issued_key: Option<IssuedKeyBanner>,
    pub logs: Vec<LogEntry>,
    pub log_source: LogSource,
    pub gateway_log_files: Vec<LogFileInfo>,
    pub gui_log_files: Vec<LogFileInfo>,
    pub selected_log_file: Option<String>,
    pub log_tail_content: String,
    pub log_tail_loading: bool,
    pub traces: Vec<TraceRow>,
    pub selected_trace_id: Option<String>,
    pub usage: usage_state::LiveUsageState,
    pub network_config: NetworkConfigDto,
    pub network_config_seq: u64,
    pub network_test_result: Option<Result<NetworkTestResultDto, String>>,
    pub network_testing: bool,
    pub provider_quotas: Option<ProviderQuotaResponse>,
    pub provider_quotas_fetched_at: Option<u64>,
    pub provider_quotas_loading: bool,
    pub provider_quotas_refreshing: HashSet<(Option<String>, String, String)>,
    pub sse_connected: bool,
    pub usage_last_refreshed: Option<u64>,
    pub pipeline: PipelineStatus,
    pub protocol: ProtocolStatus,
    pub log_filter: usize,
    pub autostart: bool,
    pub gui_ota: Option<OtaSnapshot>,
    pub gateway_ota: Option<OtaSnapshot>,
    pub local_plugins: Option<LocalPluginsSnapshot>,
    pub remote_catalog: Option<RemoteCatalogSnapshot>,
    pub catalog_syncing: bool,
    pub batch_updating_plugins: bool,
    pub skills_updating: bool,
    pub updating_plugins: HashSet<String>,
    pub storage: Option<StorageStats>,
    pub sync: Option<SyncStatus>,
    pub generated_sync_key: Option<String>,
    pub prefs: DesktopPrefs,
    pub plugin_section: PluginSection,
    pub installed_plugin_category: PluginCategory,
    pub marketplace_plugin_category: PluginCategory,
    pub snapshot_loaded: bool,
    pub pending_focus_agent: Option<String>,
    pub mcp_enabled: bool,
    pub skills_enabled: bool,
    pub router_enabled: bool,
    pub plugin_ui_cache: HashMap<String, PluginUiDescribe>,
    pub plugin_status_views: HashMap<String, StatusView>,
    pub plugin_ui_loading: HashSet<String>,
    pub plugin_ui_errors: HashMap<String, String>,
    pub plugin_action_latest: HashMap<String, (String, zenpie_x::json::Value)>,
    pub plugin_action_running: HashMap<String, String>,
    pub mcp_curated_meta: McpCuratedCatalogMeta,
    pub mcp_curated_meta_plugin: Option<String>,
    pub skills_curated_meta: SkillsCuratedCatalogMeta,
    pub skills_curated_meta_plugin: Option<String>,
    pub protocol_catalog: Option<ProtocolCatalogMeta>,
    pub protocol_snippets: Option<ProtocolSnippetsMeta>,
    pub protocol_meta_plugin: Option<String>,
    pub custom_provider_presets: Option<CustomProviderPresetsMeta>,
    pub custom_provider_presets_plugin: Option<String>,
    pub meta_requests_sent: std::sync::Mutex<HashSet<String>>,
    pub cli_install_info: CliInstallInfoDto,
    pub cli_install_busy: bool,
    #[cfg(windows)]
    pub windows_shortcuts: crate::win_shortcuts::WindowsShortcutsInfo,
    #[cfg(windows)]
    pub windows_shortcuts_busy: bool,
    pub approval: Option<ApprovalModalState>,
    pub approval_request_seq: u64,
    pub pending_remove: Option<RemoveConfirmModel>,
    pub agent_rows: Vec<LiveAgentRow>,
    pub global_rules: GlobalRulesSnapshot,
    pub agent_pending_changes: HashMap<String, (u64, bool)>,
    pub status: Status,
    pub message: Option<String>,
}

#[derive(Debug)]
pub enum UiSideEffect {
    WorkspaceChanged { switched_to_remote: bool },
    RebuildNav,
    CloseRemoteSheet,
    GuiOtaUpdated { ota: Box<OtaSnapshot> },
    GatewayOtaUpdated { ota: Box<OtaSnapshot> },
    RequestQuit,
    HydratePrefs(Box<DesktopPrefs>),
    CopyToClipboard { text: String, toast: String },
    ExternalSkills(Vec<zenpie_api::ExternalSkill>),
    ExternalSkillsLoading(bool),
    FocusInstalledProvider(String),
    Toast { message: String, is_error: bool },
    ClearOtaRestarting,
}

type PluginFingerprint = Vec<(String, String, Option<String>, bool, bool)>;

fn local_plugins_fingerprint(local: &LocalPluginsSnapshot) -> PluginFingerprint {
    local
        .installed
        .iter()
        .map(|row| {
            (
                row.id.clone(),
                row.version.clone(),
                row.sha256.clone(),
                row.enabled,
                row.active,
            )
        })
        .collect()
}

fn clear_plugin_ui_and_meta_caches(live: &mut LiveMatrix) {
    live.plugin_ui_cache.clear();
    live.plugin_status_views.clear();
    live.plugin_ui_loading.clear();
    live.plugin_ui_errors.clear();
    live.mcp_curated_meta = McpCuratedCatalogMeta::default();
    live.mcp_curated_meta_plugin = None;
    live.skills_curated_meta = SkillsCuratedCatalogMeta::default();
    live.skills_curated_meta_plugin = None;
    live.protocol_catalog = None;
    live.protocol_snippets = None;
    live.protocol_meta_plugin = None;
    live.custom_provider_presets = None;
    live.custom_provider_presets_plugin = None;
    if let Ok(mut sent) = live.meta_requests_sent.lock() {
        sent.clear();
    }
}

impl LiveMatrix {
    pub fn base(tx: SessionClient) -> Self {
        Self {
            tx,
            active_workspace: WorkspaceTarget::Local,
            local_gateway: LocalGatewayAvailability::default(),
            gateway_capabilities: GatewayCapabilities::default(),
            local_inference_url: "http://127.0.0.1:3625".into(),
            local_connection: InstanceConnectionState::Connecting,
            local_version: None,
            remote_connection: InstanceConnectionState::Connecting,
            workspace_servers: vec![],
            remote_probe_testing: false,
            remote_probe_result: None,
            probing_servers: HashSet::new(),
            remote_connect_busy: false,
            remote_connect_result: None,
            rows: vec![],
            agents: vec![],
            selected: HashMap::new(),
            drafts: HashMap::new(),
            overview: None,
            keypools: vec![],
            providers: vec![],
            provider_capabilities: vec![],
            provider_models: Default::default(),
            model_policy: Default::default(),
            web_search_policy: Default::default(),
            detailed_models: vec![],
            provider_models_refreshing: false,
            models_tab: 0,
            mcp_servers: vec![],
            reflected_tools: vec![],
            mcp_settings: zenpie_x::json::Value::Null,
            mcp_test_results: HashMap::new(),
            pending_delete_mcp: None,
            router_settings: zenpie_x::json::Value::Null,
            router_config: Default::default(),
            router_status: None,
            provider_std_settings: zenpie_x::json::Value::Null,
            peers: vec![],
            api_keys: vec![],
            admin_keys: vec![],
            zone_profiles: vec![],
            issued_key: None,
            logs: vec![],
            log_source: LogSource::Gateway,
            gateway_log_files: vec![],
            gui_log_files: vec![],
            selected_log_file: None,
            log_tail_content: String::new(),
            log_tail_loading: false,
            traces: vec![],
            selected_trace_id: None,
            usage: Default::default(),
            network_config: Default::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_fetched_at: None,
            provider_quotas_loading: false,
            provider_quotas_refreshing: HashSet::new(),
            sse_connected: false,
            usage_last_refreshed: None,
            pipeline: Default::default(),
            protocol: Default::default(),
            log_filter: 0,
            autostart: false,
            gui_ota: None,
            gateway_ota: None,
            local_plugins: None,
            remote_catalog: None,
            catalog_syncing: false,
            batch_updating_plugins: false,
            skills_updating: false,
            updating_plugins: HashSet::new(),
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: Default::default(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: false,
            pending_focus_agent: None,
            mcp_enabled: true,
            skills_enabled: false,
            router_enabled: true,
            plugin_ui_cache: HashMap::new(),
            plugin_status_views: HashMap::new(),
            plugin_ui_loading: HashSet::new(),
            plugin_ui_errors: HashMap::new(),
            plugin_action_latest: HashMap::new(),
            plugin_action_running: HashMap::new(),
            mcp_curated_meta: Default::default(),
            mcp_curated_meta_plugin: None,
            skills_curated_meta: Default::default(),
            skills_curated_meta_plugin: None,
            protocol_catalog: None,
            protocol_snippets: None,
            protocol_meta_plugin: None,
            custom_provider_presets: None,
            custom_provider_presets_plugin: None,
            meta_requests_sent: std::sync::Mutex::new(HashSet::new()),
            cli_install_info: initial_cli_install_info(),
            cli_install_busy: false,
            #[cfg(windows)]
            windows_shortcuts: crate::win_shortcuts::inspect(),
            #[cfg(windows)]
            windows_shortcuts_busy: false,
            approval: None,
            approval_request_seq: 0,
            pending_remove: None,
            agent_rows: vec![],
            global_rules: Default::default(),
            agent_pending_changes: HashMap::new(),
            status: Status::Ok,
            message: None,
        }
    }

    pub fn reset_for_workspace_switch(&mut self) {
        let prev = std::mem::replace(self, Self::base(self.tx.clone()));
        let kept_remote_conn = if !prev.active_workspace.is_local() {
            prev.active_remote_server().and_then(|s| s.online).map_or(
                InstanceConnectionState::Connecting,
                |on| {
                    if on {
                        InstanceConnectionState::Running
                    } else {
                        InstanceConnectionState::Disconnected
                    }
                },
            )
        } else {
            prev.remote_connection
        };
        macro_rules! keep {
            ($($f:ident),+ $(,)?) => { $(self.$f = prev.$f;)+ };
        }
        keep!(
            active_workspace,
            local_gateway,
            local_inference_url,
            local_connection,
            local_version,
            workspace_servers,
            remote_probe_testing,
            remote_probe_result,
            probing_servers,
            remote_connect_busy,
            remote_connect_result,
            models_tab,
            network_config_seq,
            log_source,
            gui_log_files,
            log_filter,
            autostart,
            gui_ota,
            remote_catalog,
            catalog_syncing,
            prefs,
            plugin_section,
            installed_plugin_category,
            marketplace_plugin_category,
            pending_focus_agent,
            cli_install_info,
            cli_install_busy,
            approval_request_seq,
        );
        #[cfg(windows)]
        {
            self.windows_shortcuts = prev.windows_shortcuts;
            self.windows_shortcuts_busy = prev.windows_shortcuts_busy;
        }
        self.remote_connection = kept_remote_conn;
        self.mcp_enabled = false;
        self.skills_enabled = false;
    }

    fn sync_log_file_selection(&mut self, source: LogSource, active_page: &PageId) {
        if self.log_source != source {
            return;
        }
        let sel_still_exists = self
            .selected_log_file
            .as_deref()
            .is_some_and(|sel| self.active_log_files().iter().any(|f| f.name == sel));
        if self.selected_log_file.is_some() && !sel_still_exists {
            self.selected_log_file = None;
            self.log_tail_content.clear();
        }
        let auto_file = (*active_page == PageId::Logs
            && self.selected_log_file.is_none()
            && !self.log_tail_loading)
            .then(|| self.active_log_files().first().map(|f| f.name.clone()))
            .flatten();
        if let Some(file) = auto_file {
            self.selected_log_file = Some(file.clone());
            self.log_tail_loading = true;
            let _ = self.tx.send(Command::LoadLogTail {
                source,
                file,
                lines: 200,
            });
        }
    }

    pub fn apply_update(
        &mut self,
        update: Update,
        active_page: &PageId,
        capabilities: &mut Vec<CapabilityPlugin>,
    ) -> Vec<UiSideEffect> {
        let mut effects = Vec::new();
        match update {
            Update::WorkspaceState {
                active,
                local_inference_url,
                servers,
            } => {
                let changed = self.active_workspace != active;
                let switched_to_remote = changed && !active.is_local();
                self.active_workspace = active;
                self.local_inference_url = local_inference_url;
                self.workspace_servers = servers;
                if let Some(remote_id) = self.active_workspace.remote_id()
                    && let Some(srv) = self.workspace_servers.iter().find(|s| s.id == remote_id)
                {
                    match srv.online {
                        Some(true) if !self.remote_connection.is_online() => {
                            self.remote_connection = InstanceConnectionState::Running;
                        }
                        Some(false) => {
                            self.remote_connection = InstanceConnectionState::Disconnected;
                        }
                        _ => {}
                    }
                }
                if changed {
                    self.reset_for_workspace_switch();
                    capabilities.clear();
                    effects.push(UiSideEffect::WorkspaceChanged { switched_to_remote });
                }
                effects.push(UiSideEffect::RebuildNav);
            }
            Update::LocalServiceState { state, version } => {
                self.local_connection = state;
                if let Some(ver) = version {
                    self.local_version = Some(ver);
                }
                effects.push(UiSideEffect::RebuildNav);
            }
            Update::LocalGatewayAvailability(avail) => {
                self.local_gateway = avail;
                effects.push(UiSideEffect::RebuildNav);
            }
            Update::ActiveConnectionLost => {
                if self.active_workspace.is_local() {
                    if !matches!(
                        self.local_connection,
                        InstanceConnectionState::Stopped | InstanceConnectionState::NotInstalled
                    ) {
                        self.local_connection = InstanceConnectionState::Disconnected;
                    }
                } else {
                    self.remote_connection = InstanceConnectionState::Disconnected;
                    if let Some(id) = self.active_workspace.remote_id().map(str::to_string)
                        && let Some(srv) = self.workspace_servers.iter_mut().find(|s| s.id == id)
                    {
                        srv.online = Some(false);
                    }
                }
            }
            Update::RemoteProbeTesting(testing) => self.remote_probe_testing = testing,
            Update::RemoteProbeResult(res) => self.remote_probe_result = Some(res),
            Update::RemoteServerProbing { id, testing } => {
                if testing {
                    self.probing_servers.insert(id);
                } else {
                    self.probing_servers.remove(&id);
                }
            }
            Update::RemoteConnectBusy(busy) => self.remote_connect_busy = busy,
            Update::RemoteConnectResult(res) => {
                let succeeded = res.is_ok();
                self.remote_connect_result = Some(res);
                if succeeded {
                    effects.push(UiSideEffect::CloseRemoteSheet);
                }
            }
            Update::Snapshot(caps, rows, agents, reflected_tools) => {
                if self.snapshot_loaded && *capabilities != caps {
                    clear_plugin_ui_and_meta_caches(self);
                }
                *capabilities = caps;
                self.rows = rows;
                self.agents = agents;
                self.reflected_tools = reflected_tools;
                self.snapshot_loaded = true;
                let next_conn = InstanceConnectionState::from_safe_mode(
                    self.overview.as_ref().is_some_and(|o| o.status.safe_mode),
                );
                if self.active_workspace.is_local() {
                    self.local_connection = next_conn;
                } else {
                    self.remote_connection = next_conn;
                }
                recover_startup_connection_status(
                    &mut self.status,
                    &mut self.message,
                    self.overview.is_some(),
                );
                effects.push(UiSideEffect::RebuildNav);
            }
            Update::Overview(ov) => {
                let conn = InstanceConnectionState::from_safe_mode(ov.status.safe_mode);
                if self.active_workspace.is_local() {
                    self.local_connection = conn;
                    self.local_version = Some(ov.status.version.clone());
                } else {
                    self.remote_connection = conn;
                    if let Some(id) = self.active_workspace.remote_id().map(str::to_string)
                        && let Some(srv) = self.workspace_servers.iter_mut().find(|s| s.id == id)
                    {
                        srv.online = Some(true);
                        srv.version = Some(ov.status.version.clone());
                    }
                }
                self.gateway_capabilities = ov.status.capabilities.clone();
                self.mcp_enabled = ov.status.mcp_enabled;
                self.skills_enabled = ov.status.skills_enabled;
                self.router_enabled = ov.status.router_enabled;
                self.web_search_policy.mode = ov.status.web_search_mode;
                self.overview = Some(ov);
                effects.push(UiSideEffect::RebuildNav);
            }
            Update::KeyPools(pools) => self.keypools = pools,
            Update::Providers(providers) => self.providers = providers,
            Update::ProviderCapabilities(caps) => self.provider_capabilities = caps,
            Update::ProviderModels(models) => self.provider_models = models,
            Update::ProviderModelsRefreshing(loading) => self.provider_models_refreshing = loading,
            Update::McpServers(servers) => {
                self.mcp_servers = servers;
                self.pending_delete_mcp = None;
            }
            Update::ReflectedTools(tools) => self.reflected_tools = tools,
            Update::McpSettings(settings) => self.mcp_settings = settings,
            Update::McpServerTested(res) => {
                self.mcp_test_results.insert(res.id.clone(), res);
            }
            Update::RouterSettings(settings) => self.router_settings = settings,
            Update::RouterConfig(cfg) => self.router_config = cfg,
            Update::RouterStatus(status) => self.router_status = Some(status),
            Update::ProviderStdSettings(settings) => self.provider_std_settings = settings,
            Update::ModelPolicy(policy) => self.model_policy = policy,
            Update::WebSearchPolicy(policy) => self.web_search_policy = policy,
            Update::DetailedModels(models) => self.detailed_models = models,
            Update::NetworkConfig(cfg) => {
                self.network_config = cfg;
                self.network_config_seq = self.network_config_seq.wrapping_add(1);
            }
            Update::NetworkTesting(testing) => self.network_testing = testing,
            Update::NetworkTestResult(res) => self.network_test_result = Some(res),
            Update::GatewayLogFiles(files) => {
                self.gateway_log_files = files;
                self.sync_log_file_selection(LogSource::Gateway, active_page);
            }
            Update::GuiLogFiles(files) => {
                self.gui_log_files = files;
                self.sync_log_file_selection(LogSource::Gui, active_page);
            }
            Update::LogTailLoading(loading) => self.log_tail_loading = loading,
            Update::LogTail {
                source,
                file,
                content,
            } => {
                if self.log_source == source {
                    if file.is_empty() {
                        self.selected_log_file = None;
                        self.log_tail_content.clear();
                    } else {
                        self.selected_log_file = Some(file);
                        self.log_tail_content = content;
                    }
                }
            }
            Update::PluginUiLoading { plugin_id, loading } => {
                if loading {
                    self.plugin_ui_loading.insert(plugin_id);
                } else {
                    self.plugin_ui_loading.remove(&plugin_id);
                }
            }
            Update::PluginUiLoaded {
                plugin_id,
                describe,
                status_view,
                error,
            } => {
                if let Ok(mut g) = self.meta_requests_sent.lock() {
                    g.remove(&format!("ui-load:{plugin_id}"));
                    if error.is_some() {
                        g.remove(&format!("ui-probe:{plugin_id}"));
                    }
                }
                if let Some(desc) = describe {
                    self.plugin_ui_cache.insert(plugin_id.clone(), desc);
                }
                if let Some(view) = status_view {
                    self.plugin_status_views.insert(plugin_id.clone(), view);
                }
                match error {
                    Some(err) => {
                        self.plugin_ui_errors.insert(plugin_id, err);
                    }
                    None => {
                        self.plugin_ui_errors.remove(&plugin_id);
                    }
                }
            }
            Update::PluginActionRunning {
                plugin_id,
                action_id,
            } => match action_id {
                Some(aid) => {
                    self.plugin_action_running.insert(plugin_id, aid);
                }
                None => {
                    self.plugin_action_running.remove(&plugin_id);
                }
            },
            Update::PluginActionResult {
                plugin_id,
                action_id,
                result,
            } => {
                self.plugin_action_running.remove(&plugin_id);
                self.plugin_action_latest
                    .insert(plugin_id, (action_id, result));
            }
            Update::McpCuratedMeta { plugin_id, meta } => {
                self.mcp_curated_meta_plugin = plugin_id;
                self.mcp_curated_meta = meta;
            }
            Update::SkillsCuratedMeta { plugin_id, meta } => {
                self.skills_curated_meta_plugin = plugin_id;
                self.skills_curated_meta = meta;
            }
            Update::ProtocolMeta {
                plugin_id,
                catalog,
                snippets,
            } => {
                self.protocol_meta_plugin = plugin_id;
                self.protocol_catalog = catalog;
                self.protocol_snippets = snippets;
            }
            Update::CustomProviderPresets { plugin_id, meta } => {
                self.custom_provider_presets_plugin = plugin_id;
                self.custom_provider_presets = meta;
            }
            Update::CliInstallInfo(info) => self.cli_install_info = info,
            Update::CliInstallBusy(busy) => self.cli_install_busy = busy,
            #[cfg(windows)]
            Update::WindowsShortcuts(info) => self.windows_shortcuts = info,
            #[cfg(windows)]
            Update::WindowsShortcutsBusy(busy) => self.windows_shortcuts_busy = busy,
            Update::Peers(peers) => self.peers = peers,
            Update::ApiKeys(keys) => self.api_keys = keys,
            Update::AdminKeys(keys) => self.admin_keys = keys,
            Update::ZoneProfiles(profiles) => self.zone_profiles = profiles,
            Update::IssuedKey(banner) => self.issued_key = Some(banner),
            Update::Logs(logs) => {
                self.logs = logs;
                self.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
            }
            Update::Traces(traces) => {
                self.usage.prune_completed_traces(&traces);
                self.traces = traces;
                self.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
            }
            Update::InFlightSnapshot {
                requested_at,
                mut items,
            } => {
                if self.usage.flight_order.reconcile(
                    requested_at,
                    &mut items,
                    self.usage.inflight.iter(),
                ) {
                    self.usage.set_inflight_snapshot(items);
                }
            }
            Update::RequestPhaseEvent(ev) => {
                self.usage.flight_order.observe(&ev);
                self.usage.apply_phase_event(ev);
            }
            Update::UsageStatus(st) => self.usage.status = Some(st),
            Update::UsageSummary(sum) => {
                self.usage.summary = Some(sum);
                self.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
            }
            Update::UsageBudget(budget) => self.usage.budget = budget,
            Update::FlowMetrics(fm) => self.usage.flow_metrics = Some(fm),
            Update::TraceDetail { request_id, result } => {
                self.usage
                    .apply_trace_detail(&request_id, result.map(|d| *d));
            }
            Update::TracePreview { request_id, result } => {
                self.usage.apply_trace_preview(&request_id, result);
            }
            Update::ProviderQuotas(quotas) => {
                self.provider_quotas = Some(quotas);
                self.provider_quotas_fetched_at = Some(zenpie_x::now_unix_secs());
                self.provider_quotas_loading = false;
                self.provider_quotas_refreshing.clear();
            }
            Update::ProviderQuotasLoading(loading) => self.provider_quotas_loading = loading,
            Update::ProviderQuotaRefreshing {
                node_id,
                plugin_id,
                provider_id,
                loading,
            } => {
                if loading {
                    self.provider_quotas_refreshing
                        .insert((node_id, plugin_id, provider_id));
                } else {
                    self.provider_quotas_refreshing
                        .remove(&(node_id, plugin_id, provider_id));
                }
            }
            Update::ProviderQuotaEntryUpdated(entry) => {
                let key = (
                    entry.node_id.clone(),
                    entry.plugin_id.clone(),
                    entry.provider_id.clone(),
                );
                self.provider_quotas_refreshing.remove(&key);
                let now = if entry.fetched_at > 0 {
                    entry.fetched_at
                } else {
                    zenpie_x::now_unix_secs()
                };
                let resp = self
                    .provider_quotas
                    .get_or_insert_with(|| ProviderQuotaResponse {
                        fetched_at: now,
                        entries: Vec::new(),
                        remote_nodes: Vec::new(),
                    });
                if let Some(existing) = resp.entries.iter_mut().find(|e| {
                    e.node_id == entry.node_id
                        && e.plugin_id == entry.plugin_id
                        && e.provider_id == entry.provider_id
                }) {
                    *existing = entry;
                } else {
                    resp.entries.push(entry);
                    zenpie_x::sort::sort_by(&mut resp.entries, |a, b| {
                        a.node_id
                            .is_some()
                            .cmp(&b.node_id.is_some())
                            .then_with(|| a.node_id.cmp(&b.node_id))
                            .then_with(|| a.plugin_id.cmp(&b.plugin_id))
                            .then_with(|| a.provider_id.cmp(&b.provider_id))
                    });
                }
                resp.fetched_at = resp.fetched_at.max(now);
                self.provider_quotas_fetched_at = Some(now);
            }
            Update::Pipeline(pipeline) => self.pipeline = pipeline,
            Update::Protocol(protocol) => self.protocol = protocol,
            Update::Autostart(enabled) => self.autostart = enabled,
            Update::GuiOta(ota) => {
                effects.push(UiSideEffect::GuiOtaUpdated { ota: Box::new(ota) });
            }
            Update::GatewayOta(ota) => {
                effects.push(UiSideEffect::GatewayOtaUpdated { ota: Box::new(ota) });
            }
            Update::QuitApp => {
                effects.push(UiSideEffect::RequestQuit);
            }
            Update::Saved(row) => {
                let id = row_key(&row);
                if self.drafts.get(&id) == Some(&row) {
                    self.drafts.remove(&id);
                }
                if let Some(saved) = self.rows.iter_mut().find(|r| row_key(r) == id) {
                    *saved = row;
                } else {
                    self.rows.push(row);
                }
                let msg = host_t(HostKey::StateAssignmentSaved);
                self.message = Some(msg.into());
                effects.push(UiSideEffect::Toast {
                    message: msg.into(),
                    is_error: false,
                });
            }
            Update::SavedBatch(rows) => {
                let count = rows.len();
                for row in rows {
                    let id = row_key(&row);
                    self.drafts.remove(&id);
                    if let Some(saved) = self.rows.iter_mut().find(|r| row_key(r) == id) {
                        *saved = row;
                    } else {
                        self.rows.push(row);
                    }
                }
                let count_s = count.to_string();
                let msg = host_f(HostKey::StateBatchUpdated, &[("count", &count_s)]);
                self.message = Some(msg.clone());
                effects.push(UiSideEffect::Toast {
                    message: msg,
                    is_error: false,
                });
            }
            Update::LocalPlugins(local) => {
                let changed = self.local_plugins.as_ref().is_some_and(|prev| {
                    local_plugins_fingerprint(prev) != local_plugins_fingerprint(&local)
                });
                if changed {
                    clear_plugin_ui_and_meta_caches(self);
                }
                crate::agent_labels::sync_from_local_plugins(&local);
                self.local_plugins = Some(local);
            }
            Update::RemoteCatalog(remote) => {
                crate::agent_labels::sync_from_remote_catalog(&remote);
                self.remote_catalog = Some(remote);
            }
            Update::CatalogIcons(icons) => {
                if let Some(remote) = &mut self.remote_catalog {
                    remote.icons = icons;
                }
            }
            Update::CatalogSyncing(syncing) => self.catalog_syncing = syncing,
            Update::SafePluginUpdatesRunning(running) => self.batch_updating_plugins = running,
            Update::SkillsUpdating(running) => self.skills_updating = running,
            Update::PluginUpdating {
                plugin_id,
                updating,
            } => {
                if updating {
                    self.updating_plugins.insert(plugin_id);
                } else {
                    self.updating_plugins.remove(&plugin_id);
                }
            }
            Update::Storage(stats) => self.storage = Some(stats),
            Update::Sync(sync) => self.sync = Some(sync),
            Update::GeneratedSyncKey(phrase) => self.generated_sync_key = Some(phrase),
            Update::DesktopPrefs(prefs) => {
                self.plugin_section = prefs.plugin_section;
                self.installed_plugin_category = prefs.installed_plugin_category;
                self.marketplace_plugin_category = prefs.marketplace_plugin_category;
                self.selected = prefs
                    .selections
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let snapshot_prefs = prefs.clone();
                self.prefs = prefs;
                effects.push(UiSideEffect::HydratePrefs(Box::new(snapshot_prefs)));
            }
            Update::Approval(dialog) => {
                self.approval = Some(ApprovalModalState::Ready(Box::new(dialog)))
            }
            Update::InstallPreviewReady { request_id, dialog } => {
                let matches_inflight = matches!(
                    self.approval.as_ref(),
                    Some(ApprovalModalState::Loading(ctx)) if ctx.request_id == request_id
                );
                if matches_inflight {
                    self.approval = Some(ApprovalModalState::Ready(Box::new(dialog)));
                    self.status = Status::Ok;
                    self.message = None;
                }
            }
            Update::InstallPreviewFailed { request_id, error } => {
                let matched_ctx = match self.approval.as_ref() {
                    Some(ApprovalModalState::Loading(ctx)) if ctx.request_id == request_id => {
                        Some(ctx.clone())
                    }
                    _ => None,
                };
                if let Some(context) = matched_ctx {
                    self.approval = Some(ApprovalModalState::Failed {
                        context,
                        error: error.clone(),
                    });
                    self.status = Status::Error;
                    self.message = Some(error);
                }
            }
            Update::Agents(rows) => {
                self.agent_rows = rows;
                crate::agent_labels::sync_from_live_agent_rows(&self.agent_rows);
            }
            Update::GlobalRules(snap) => self.global_rules = snap,
            Update::AgentPendingChanges {
                plugin_id,
                fingerprint,
                has_changes,
            } => {
                self.agent_pending_changes
                    .insert(plugin_id, (fingerprint, has_changes));
            }
            Update::AgentSynced {
                plugin_id,
                snapshot,
            } => {
                self.agent_pending_changes.remove(&plugin_id);
                if let Some(r) = self
                    .agent_rows
                    .iter_mut()
                    .find(|r| r.plugin_id == plugin_id)
                {
                    r.last_snapshot = Some(snapshot);
                }
            }
            Update::AgentLaunchCommandReady {
                display_name,
                command,
            } => {
                effects.push(UiSideEffect::CopyToClipboard {
                    text: command,
                    toast: host_f(HostKey::StateLaunchCmdCopied, &[("name", &display_name)]),
                });
            }
            Update::ExternalSkills(skills) => {
                effects.push(UiSideEffect::ExternalSkills(skills));
            }
            Update::ExternalSkillsLoading(loading) => {
                effects.push(UiSideEffect::ExternalSkillsLoading(loading));
            }
            Update::SseConnected(connected) => {
                self.sse_connected = connected;
                if !connected {
                    self.usage.clear_inflight();
                } else {
                    let next_conn = InstanceConnectionState::from_safe_mode(
                        self.overview.as_ref().is_some_and(|o| o.status.safe_mode),
                    );
                    if self.active_workspace.is_local() {
                        self.local_connection = next_conn;
                    } else {
                        self.remote_connection = next_conn;
                        if let Some(id) = self.active_workspace.remote_id().map(str::to_string)
                            && let Some(srv) =
                                self.workspace_servers.iter_mut().find(|s| s.id == id)
                        {
                            srv.online = Some(true);
                        }
                    }
                    if self.status != Status::Ok {
                        recover_startup_connection_status(
                            &mut self.status,
                            &mut self.message,
                            self.overview.is_some(),
                        );
                    }
                }
            }
            Update::ProviderPluginInstalled { plugin_id } => {
                effects.push(UiSideEffect::FocusInstalledProvider(plugin_id));
            }
            Update::Notice(msg) => {
                if !matches!(self.approval, Some(ApprovalModalState::Loading(_))) {
                    self.approval = None;
                }
                self.pending_remove = None;
                self.status = Status::Ok;
                self.message = Some(msg.clone());
                effects.push(UiSideEffect::Toast {
                    message: msg,
                    is_error: false,
                });
            }
            Update::Error(message) => {
                if !crate::updater::is_ota_apply_in_progress() {
                    effects.push(UiSideEffect::ClearOtaRestarting);
                }
                self.status = Status::Error;
                self.message = Some(message.clone());
                effects.push(UiSideEffect::Toast {
                    message,
                    is_error: true,
                });
            }
        }
        effects
    }
}
