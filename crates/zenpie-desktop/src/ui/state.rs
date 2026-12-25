mod appearance;
pub mod helpers;
mod navigation;
pub mod preview_fixture;
pub mod usage_state;

pub use helpers::{
    ApprovalLoadingContext, ApprovalModalState, OTA_CHECKING_MESSAGE, OTA_DOWNLOADING_MESSAGE,
    PaletteAction, PaletteItem, RowKey, TOAST_AUTO_DISMISS, compact_host_port,
    filter_palette_items, format_bytes, format_synced_ago, initial_cli_install_info,
    initial_install_info, pipeline_status_to_config, row_key,
};

use super::protocol::{ProtocolCatalogMeta, ProtocolSnippetsMeta};
use crate::agent_sync::GlobalRulesSnapshot;
use crate::cli_install::CliInstallInfo;
use crate::federation::TraceRow;
use crate::hub::CustomProviderPresetsMeta;
use crate::matrix::MatrixRow;
use crate::matrix::catalog::McpCuratedCatalogMeta;
use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
use crate::pages::Status;
use crate::plugins::{LocalPluginsSnapshot, RemoteCatalogSnapshot, RemoveConfirmModel};
use crate::prefs::DesktopPrefs;
use crate::session::{
    Command, InstanceConnectionState, IssuedKeyBanner, LiveAgentRow, LiveOverview, OtaSnapshot,
    RemoteProbeReport, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{PluginCategory, PluginSection};
use crate::win_install::InstallInfo;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpServerInfo, McpServerTestResult,
    ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, PeerInfo, PipelineStatus,
    PluginUiDescribe, PoolStatus, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaResponse, ReflectedToolInfo, RouterConfigDto,
    RouterStatus, StatusView, StorageStats, SyncStatus, WebSearchPolicyDto, ZoneProfile,
};

#[derive(Debug)]
pub struct LiveMatrix {
    pub tx: UnboundedSender<Command>,
    pub active_workspace: WorkspaceTarget,
    pub local_inference_url: String,
    pub local_connection: InstanceConnectionState,
    pub local_version: Option<String>,
    pub remote_connection: InstanceConnectionState,
    pub workspace_servers: Vec<WorkspaceServerSummary>,
    pub remote_probe_testing: bool,
    pub remote_probe_result: Option<Result<RemoteProbeReport, String>>,
    pub probing_servers: BTreeSet<String>,
    pub remote_connect_busy: bool,
    pub remote_connect_result: Option<Result<String, String>>,
    pub rows: Vec<MatrixRow>,
    pub agents: Vec<String>,
    pub selected: BTreeMap<String, String>,
    pub drafts: BTreeMap<RowKey, MatrixRow>,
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
    pub mcp_settings: serde_json::Value,
    pub mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub pending_delete_mcp: Option<String>,
    pub router_settings: serde_json::Value,
    pub router_config: RouterConfigDto,
    pub router_status: Option<RouterStatus>,
    pub provider_std_settings: serde_json::Value,
    pub peers: Vec<PeerInfo>,
    pub api_keys: Vec<KeySummary>,
    pub admin_keys: Vec<KeySummary>,
    pub zone_profiles: Vec<ZoneProfile>,
    pub issued_key: Option<IssuedKeyBanner>,
    pub logs: Vec<LogEntry>,
    pub log_files: Vec<LogFileInfo>,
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
    pub provider_quotas_refreshing: BTreeSet<(String, String)>,
    pub sse_connected: bool,
    pub usage_last_refreshed: Option<u64>,
    pub pipeline: PipelineStatus,
    pub protocol: ProtocolStatus,
    pub log_filter: usize,
    pub autostart: bool,
    pub ota: Option<OtaSnapshot>,
    pub local_plugins: Option<LocalPluginsSnapshot>,
    pub remote_catalog: Option<RemoteCatalogSnapshot>,
    pub catalog_syncing: bool,
    pub batch_updating_plugins: bool,
    pub updating_plugins: BTreeSet<String>,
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
    pub plugin_ui_cache: BTreeMap<String, PluginUiDescribe>,
    pub plugin_status_views: BTreeMap<String, StatusView>,
    pub plugin_ui_loading: BTreeSet<String>,
    pub plugin_ui_errors: BTreeMap<String, String>,
    pub plugin_action_results: BTreeMap<(String, String), serde_json::Value>,
    pub plugin_action_latest: BTreeMap<String, (String, serde_json::Value)>,
    pub plugin_action_running: BTreeMap<String, String>,
    pub mcp_curated_meta: McpCuratedCatalogMeta,
    pub mcp_curated_meta_plugin: Option<String>,
    pub skills_curated_meta: SkillsCuratedCatalogMeta,
    pub skills_curated_meta_plugin: Option<String>,
    pub protocol_catalog: Option<ProtocolCatalogMeta>,
    pub protocol_snippets: Option<ProtocolSnippetsMeta>,
    pub protocol_meta_plugin: Option<String>,
    pub custom_provider_presets: Option<CustomProviderPresetsMeta>,
    pub custom_provider_presets_plugin: Option<String>,
    pub meta_requests_sent: std::sync::Mutex<BTreeSet<String>>,
    pub install_info: InstallInfo,
    pub cli_install_info: CliInstallInfo,
    pub cli_install_busy: bool,
    pub approval: Option<ApprovalModalState>,
    pub approval_request_seq: u64,
    pub pending_remove: Option<RemoveConfirmModel>,
    pub agent_rows: Vec<LiveAgentRow>,
    pub global_rules: GlobalRulesSnapshot,
    pub agent_pending_changes: BTreeMap<String, (u64, bool)>,
    pub status: Status,
    pub message: Option<String>,
}

impl LiveMatrix {
    pub fn base(tx: UnboundedSender<Command>) -> Self {
        Self {
            tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: "http://127.0.0.1:3625".into(),
            local_connection: InstanceConnectionState::Running,
            local_version: Some(env!("CARGO_PKG_VERSION").into()),
            remote_connection: InstanceConnectionState::Running,
            workspace_servers: vec![],
            remote_probe_testing: false,
            remote_probe_result: None,
            probing_servers: BTreeSet::new(),
            remote_connect_busy: false,
            remote_connect_result: None,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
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
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: serde_json::Value::Null,
            router_config: Default::default(),
            router_status: None,
            provider_std_settings: serde_json::Value::Null,
            peers: vec![],
            api_keys: vec![],
            admin_keys: vec![],
            zone_profiles: vec![],
            issued_key: None,
            logs: vec![],
            log_files: vec![],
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
            provider_quotas_refreshing: BTreeSet::new(),
            sse_connected: false,
            usage_last_refreshed: None,
            pipeline: Default::default(),
            protocol: Default::default(),
            log_filter: 0,
            autostart: false,
            ota: None,
            local_plugins: None,
            remote_catalog: None,
            catalog_syncing: false,
            batch_updating_plugins: false,
            updating_plugins: BTreeSet::new(),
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
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            plugin_action_latest: BTreeMap::new(),
            plugin_action_running: BTreeMap::new(),
            mcp_curated_meta: Default::default(),
            mcp_curated_meta_plugin: None,
            skills_curated_meta: Default::default(),
            skills_curated_meta_plugin: None,
            protocol_catalog: None,
            protocol_snippets: None,
            protocol_meta_plugin: None,
            custom_provider_presets: None,
            custom_provider_presets_plugin: None,
            meta_requests_sent: std::sync::Mutex::new(BTreeSet::new()),
            install_info: initial_install_info(),
            cli_install_info: initial_cli_install_info(),
            cli_install_busy: false,
            approval: None,
            approval_request_seq: 0,
            pending_remove: None,
            agent_rows: vec![],
            global_rules: Default::default(),
            agent_pending_changes: BTreeMap::new(),
            status: Status::Ok,
            message: None,
        }
    }

    fn reset_for_workspace_switch(&mut self) {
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
            sse_connected,
            usage_last_refreshed,
            pipeline,
            protocol,
            log_filter,
            autostart,
            ota,
            remote_catalog,
            catalog_syncing,
            generated_sync_key,
            prefs,
            plugin_section,
            installed_plugin_category,
            marketplace_plugin_category,
            pending_focus_agent,
            router_enabled,
            install_info,
            cli_install_info,
            cli_install_busy,
            approval_request_seq,
            global_rules,
            status,
            message,
        );
        self.remote_connection = kept_remote_conn;
        self.mcp_enabled = false;
        self.skills_enabled = false;
    }
}

use super::ShellView;
use crate::session::{self, Update};
use crate::tokens::size;
pub(in crate::ui) use appearance::FontDownloadOutcome;
use cpui::Ui;
pub(in crate::ui) use helpers::{apply_ota_update, recover_startup_connection_status};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

impl ShellView {
    pub fn attach_waker(&mut self, waker: cpui::Waker) {
        if let Ok(mut guard) = self.wake_slot.write() {
            let cb = waker.clone();
            *guard = Some(Arc::new(move || cb.wake()));
        }
        waker.wake();
    }

    pub fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.pending_quit)
    }

    pub(in crate::ui) fn push_toast(&mut self, message: impl Into<String>, is_error: bool) {
        let msg = message.into();
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.toast_last_text.as_deref() == Some(trimmed) {
            return;
        }
        self.toast_last_text = Some(trimmed.to_string());
        self.pending_toasts.push((trimmed.to_string(), is_error));
    }

    pub fn connect_local(&mut self) {
        let (tx, updates) = session::connect_with_waker_and_ui_busy(
            Arc::clone(&self.wake_slot),
            Arc::clone(&self.ui_busy),
        );
        self.updates_rx = Some(updates);
        self.capabilities.clear();
        self.live = Some(LiveMatrix {
            local_connection: InstanceConnectionState::Connecting,
            local_version: None,
            remote_connection: InstanceConnectionState::Connecting,
            models_tab: usize::from(self.page == crate::shell::PageId::Routing),
            mcp_enabled: false,
            router_enabled: false,
            status: Status::Idle,
            message: Some("正在连接本地服务…".into()),
            ..LiveMatrix::base(tx)
        });
        self.rebuild_nav();
        self.on_page_entered();
    }

    pub fn poll_updates(&mut self) -> bool {
        let mut changed = false;

        let mut drained = Vec::new();
        if let Some(rx) = &mut self.updates_rx {
            while let Ok(update) = rx.try_recv() {
                drained.push(update);
            }
        }
        for update in drained {
            self.apply_session_update(update);
            changed = true;
        }

        if self.poll_font_download() {
            changed = true;
        }

        let now = Instant::now();
        if let Some(deadline) = self.gateway_copied_until
            && now >= deadline
        {
            self.gateway_copied_until = None;
            self.gateway_copied = false;
            changed = true;
        }
        if let Some(deadline) = self.bounds_save_deadline
            && now >= deadline
        {
            self.bounds_save_deadline = None;
            self.persist_prefs();
        }

        changed
    }

    pub(in crate::ui) fn record_window_bounds(&mut self, ui: &Ui<'_>) {
        let (raw_w, raw_h) = ui.window_size();
        let w = raw_w.max(size::MIN_WINDOW.0);
        let h = raw_h.max(size::MIN_WINDOW.1);
        let pos = ui.window_position();
        let maximized = ui.window_maximized();
        self.last_window_geometry = (w, h, pos, maximized);

        let Some(live) = &mut self.live else { return };
        let prev = &live.prefs.window;
        let pos_same = match (prev.x, prev.y, pos) {
            (Some(px), Some(py), Some((x, y))) => (px - x).abs() < 2.0 && (py - y).abs() < 2.0,
            (_, _, None) => true,
            _ => false,
        };
        let unchanged = prev.maximized == maximized
            && (prev.width - w).abs() < 2.0
            && (prev.height - h).abs() < 2.0
            && pos_same;
        if unchanged {
            return;
        }
        live.prefs.window.maximized = maximized;
        if !maximized {
            live.prefs.window.width = w;
            live.prefs.window.height = h;
            if let Some((x, y)) = pos {
                live.prefs.window.x = Some(x);
                live.prefs.window.y = Some(y);
            }
        }
        self.bounds_save_deadline = Some(Instant::now() + Duration::from_millis(400));
    }

    pub(in crate::ui) fn apply_session_update(&mut self, update: Update) {
        let Some(live) = &mut self.live else { return };
        let mut toast_event: Option<(String, bool)> = None;
        let mut focus_installed_provider: Option<String> = None;

        match update {
            Update::WorkspaceState {
                active,
                local_inference_url,
                servers,
            } => {
                let changed = live.active_workspace != active;
                let switched_to_remote = changed && !active.is_local();
                live.active_workspace = active;
                live.local_inference_url = local_inference_url;
                live.workspace_servers = servers;
                if let Some(remote_id) = live.active_workspace.remote_id()
                    && let Some(srv) = live.workspace_servers.iter().find(|s| s.id == remote_id)
                {
                    match srv.online {
                        Some(true) if !live.remote_connection.is_online() => {
                            live.remote_connection = InstanceConnectionState::Running;
                        }
                        Some(false) => {
                            live.remote_connection = InstanceConnectionState::Disconnected;
                        }
                        _ => {}
                    }
                }
                if changed {
                    live.reset_for_workspace_switch();
                    self.capabilities.clear();
                    crate::ui::agents::reset_agents_ui_for_workspace_switch();
                    self.clear_plugin_inspector();
                    self.update_dialog_open = false;
                }
                if switched_to_remote {
                    self.expanded_groups
                        .remove(&crate::shell::NavGroupId::Settings);
                    self.goto(crate::shell::PageId::Overview);
                }
                self.rebuild_nav();
            }
            Update::LocalServiceState { state, version } => {
                live.local_connection = state;
                if let Some(ver) = version {
                    live.local_version = Some(ver);
                }
            }
            Update::ActiveConnectionLost => {
                if live.active_workspace.is_local() {
                    if live.local_connection != InstanceConnectionState::Stopped {
                        live.local_connection = InstanceConnectionState::Disconnected;
                    }
                } else {
                    live.remote_connection = InstanceConnectionState::Disconnected;
                    if let Some(id) = live.active_workspace.remote_id().map(str::to_string)
                        && let Some(srv) = live.workspace_servers.iter_mut().find(|s| s.id == id)
                    {
                        srv.online = Some(false);
                    }
                }
            }
            Update::RemoteProbeTesting(testing) => live.remote_probe_testing = testing,
            Update::RemoteProbeResult(res) => live.remote_probe_result = Some(res),
            Update::RemoteServerProbing { id, testing } => {
                if testing {
                    live.probing_servers.insert(id);
                } else {
                    live.probing_servers.remove(&id);
                }
            }
            Update::RemoteConnectBusy(busy) => live.remote_connect_busy = busy,
            Update::RemoteConnectResult(res) => {
                let succeeded = res.is_ok();
                live.remote_connect_result = Some(res);
                if succeeded {
                    self.remote_sheet_open = false;
                    self.pending_pairing_prefill = None;
                }
            }
            Update::Snapshot(caps, rows, agents, reflected_tools) => {
                if live.snapshot_loaded && self.capabilities != caps {
                    clear_plugin_ui_and_meta_caches(live);
                }
                self.capabilities = caps;
                live.rows = rows;
                live.agents = agents;
                live.reflected_tools = reflected_tools;
                live.snapshot_loaded = true;
                let next_conn = InstanceConnectionState::from_safe_mode(
                    live.overview.as_ref().is_some_and(|o| o.status.safe_mode),
                );
                if live.active_workspace.is_local() {
                    live.local_connection = next_conn;
                } else {
                    live.remote_connection = next_conn;
                }
                recover_startup_connection_status(
                    &mut live.status,
                    &mut live.message,
                    live.overview.is_some(),
                );
                self.rebuild_nav();
            }
            Update::Overview(ov) => {
                let conn = InstanceConnectionState::from_safe_mode(ov.status.safe_mode);
                if live.active_workspace.is_local() {
                    live.local_connection = conn;
                    live.local_version = Some(ov.status.version.clone());
                } else {
                    live.remote_connection = conn;
                    if let Some(id) = live.active_workspace.remote_id().map(str::to_string)
                        && let Some(srv) = live.workspace_servers.iter_mut().find(|s| s.id == id)
                    {
                        srv.online = Some(true);
                        srv.version = Some(ov.status.version.clone());
                    }
                }
                live.mcp_enabled = ov.status.mcp_enabled;
                live.skills_enabled = ov.status.skills_enabled;
                live.router_enabled = ov.status.router_enabled;
                live.web_search_policy.mode = ov.status.web_search_mode;
                live.overview = Some(ov);
                self.rebuild_nav();
            }
            Update::KeyPools(pools) => live.keypools = pools,
            Update::Providers(providers) => live.providers = providers,
            Update::ProviderCapabilities(caps) => live.provider_capabilities = caps,
            Update::ProviderModels(models) => live.provider_models = models,
            Update::ProviderModelsRefreshing(loading) => live.provider_models_refreshing = loading,
            Update::McpServers(servers) => {
                live.mcp_servers = servers;
                live.pending_delete_mcp = None;
            }
            Update::ReflectedTools(tools) => live.reflected_tools = tools,
            Update::McpSettings(settings) => live.mcp_settings = settings,
            Update::McpServerTested(res) => {
                live.mcp_test_results.insert(res.id.clone(), res);
            }
            Update::RouterSettings(settings) => live.router_settings = settings,
            Update::RouterConfig(cfg) => live.router_config = cfg,
            Update::RouterStatus(status) => live.router_status = Some(status),
            Update::ProviderStdSettings(settings) => live.provider_std_settings = settings,
            Update::ModelPolicy(policy) => live.model_policy = policy,
            Update::WebSearchPolicy(policy) => live.web_search_policy = policy,
            Update::DetailedModels(models) => live.detailed_models = models,
            Update::NetworkConfig(cfg) => {
                live.network_config = cfg;
                live.network_config_seq = live.network_config_seq.wrapping_add(1);
            }
            Update::NetworkTesting(testing) => live.network_testing = testing,
            Update::NetworkTestResult(res) => live.network_test_result = Some(res),
            Update::LogFiles(files) => {
                if let Some(sel) = live.selected_log_file.as_deref()
                    && !files.iter().any(|f| f.name == sel)
                {
                    live.selected_log_file = None;
                    live.log_tail_content.clear();
                }
                let auto_file = (self.page == crate::shell::PageId::Logs
                    && live.selected_log_file.is_none()
                    && !live.log_tail_loading)
                    .then(|| files.first().map(|f| f.name.clone()))
                    .flatten();
                live.log_files = files;
                if let Some(file) = auto_file {
                    live.selected_log_file = Some(file.clone());
                    live.log_tail_loading = true;
                    let _ = live.tx.send(Command::LoadLogTail { file, lines: 200 });
                }
            }
            Update::LogTailLoading(loading) => live.log_tail_loading = loading,
            Update::LogTail { file, content } => {
                if file.is_empty() {
                    live.selected_log_file = None;
                    live.log_tail_content.clear();
                } else {
                    live.selected_log_file = Some(file);
                    live.log_tail_content = content;
                }
            }
            Update::PluginUiLoading { plugin_id, loading } => {
                if loading {
                    live.plugin_ui_loading.insert(plugin_id);
                } else {
                    live.plugin_ui_loading.remove(&plugin_id);
                }
            }
            Update::PluginUiLoaded {
                plugin_id,
                describe,
                status_view,
                error,
            } => {
                if let Some(desc) = describe {
                    live.plugin_ui_cache.insert(plugin_id.clone(), desc);
                }
                if let Some(view) = status_view {
                    live.plugin_status_views.insert(plugin_id.clone(), view);
                }
                match error {
                    Some(err) => {
                        live.plugin_ui_errors.insert(plugin_id, err);
                    }
                    None => {
                        live.plugin_ui_errors.remove(&plugin_id);
                    }
                }
            }
            Update::PluginActionRunning {
                plugin_id,
                action_id,
            } => match action_id {
                Some(aid) => {
                    live.plugin_action_running.insert(plugin_id, aid);
                }
                None => {
                    live.plugin_action_running.remove(&plugin_id);
                }
            },
            Update::PluginActionResult {
                plugin_id,
                action_id,
                result,
            } => {
                live.plugin_action_running.remove(&plugin_id);
                live.plugin_action_latest
                    .insert(plugin_id.clone(), (action_id.clone(), result.clone()));
                live.plugin_action_results
                    .insert((plugin_id, action_id), result);
            }
            Update::McpCuratedMeta { plugin_id, meta } => {
                live.mcp_curated_meta_plugin = plugin_id;
                live.mcp_curated_meta = meta;
            }
            Update::SkillsCuratedMeta { plugin_id, meta } => {
                live.skills_curated_meta_plugin = plugin_id;
                live.skills_curated_meta = meta;
            }
            Update::ProtocolMeta {
                plugin_id,
                catalog,
                snippets,
            } => {
                live.protocol_meta_plugin = plugin_id;
                live.protocol_catalog = catalog;
                live.protocol_snippets = snippets;
            }
            Update::CustomProviderPresets { plugin_id, meta } => {
                live.custom_provider_presets_plugin = plugin_id;
                live.custom_provider_presets = meta;
            }
            Update::InstallInfo(info) => live.install_info = info,
            Update::CliInstallInfo(info) => live.cli_install_info = info,
            Update::CliInstallBusy(busy) => live.cli_install_busy = busy,
            Update::Peers(peers) => live.peers = peers,
            Update::ApiKeys(keys) => live.api_keys = keys,
            Update::AdminKeys(keys) => live.admin_keys = keys,
            Update::ZoneProfiles(profiles) => live.zone_profiles = profiles,
            Update::IssuedKey(banner) => live.issued_key = Some(banner),
            Update::Logs(logs) => {
                live.logs = logs;
                live.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
            }
            Update::Traces(traces) => {
                live.usage.prune_completed_traces(&traces);
                live.traces = traces;
                live.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
            }
            Update::InFlightSnapshot(items) => live.usage.set_inflight_snapshot(items),
            Update::RequestPhaseEvent(ev) => live.usage.apply_phase_event(ev),
            Update::UsageStatus(st) => live.usage.status = Some(st),
            Update::UsageSummary(sum) => {
                live.usage.summary = Some(sum);
                live.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
            }
            Update::UsageBudget(budget) => {
                live.usage.budget = budget;
            }
            Update::FlowMetrics(fm) => live.usage.flow_metrics = Some(fm),
            Update::TraceDetail { request_id, result } => {
                live.usage
                    .apply_trace_detail(&request_id, result.map(|d| *d));
            }
            Update::TracePreview { request_id, result } => {
                live.usage.apply_trace_preview(&request_id, result);
            }
            Update::ProviderQuotas(quotas) => {
                live.provider_quotas = Some(quotas);
                live.provider_quotas_fetched_at = Some(zenpie_x::now_unix_secs());
                live.provider_quotas_loading = false;
                live.provider_quotas_refreshing.clear();
            }
            Update::ProviderQuotasLoading(loading) => live.provider_quotas_loading = loading,
            Update::ProviderQuotaRefreshing {
                plugin_id,
                provider_id,
                loading,
            } => {
                if loading {
                    live.provider_quotas_refreshing
                        .insert((plugin_id, provider_id));
                } else {
                    live.provider_quotas_refreshing
                        .remove(&(plugin_id, provider_id));
                }
            }
            Update::ProviderQuotaEntryUpdated(entry) => {
                let key = (entry.plugin_id.clone(), entry.provider_id.clone());
                live.provider_quotas_refreshing.remove(&key);
                let now = if entry.fetched_at > 0 {
                    entry.fetched_at
                } else {
                    zenpie_x::now_unix_secs()
                };
                let resp = live
                    .provider_quotas
                    .get_or_insert_with(|| ProviderQuotaResponse {
                        fetched_at: now,
                        entries: Vec::new(),
                    });
                if let Some(existing) = resp
                    .entries
                    .iter_mut()
                    .find(|e| e.plugin_id == entry.plugin_id && e.provider_id == entry.provider_id)
                {
                    *existing = entry;
                } else {
                    resp.entries.push(entry);
                    resp.entries.sort_by(|a, b| {
                        a.plugin_id
                            .cmp(&b.plugin_id)
                            .then_with(|| a.provider_id.cmp(&b.provider_id))
                    });
                }
                resp.fetched_at = resp.fetched_at.max(now);
                live.provider_quotas_fetched_at = Some(now);
            }
            Update::Pipeline(pipeline) => live.pipeline = pipeline,
            Update::Protocol(protocol) => live.protocol = protocol,
            Update::Autostart(enabled) => live.autostart = enabled,
            Update::Ota(ota) => {
                if !matches!(ota.state, zenpie_x::ota::UpdateState::Ready(_))
                    && !crate::updater::is_ota_apply_in_progress()
                {
                    self.ota_restarting = false;
                }
                apply_ota_update(&mut self.ota_hint, &mut live.message, &mut live.ota, ota);
                self.refresh_ota_disk_status_now();
            }
            Update::QuitApp => {
                self.pending_quit = true;
            }
            Update::Saved(row) => {
                let id = row_key(&row);
                if live.drafts.get(&id) == Some(&row) {
                    live.drafts.remove(&id);
                }
                if let Some(saved) = live.rows.iter_mut().find(|r| row_key(r) == id) {
                    *saved = row;
                } else {
                    live.rows.push(row);
                }
                live.message = Some("分配已保存".into());
                toast_event = Some(("分配已保存".into(), false));
            }
            Update::SavedBatch(rows) => {
                let count = rows.len();
                for row in rows {
                    let id = row_key(&row);
                    live.drafts.remove(&id);
                    if let Some(saved) = live.rows.iter_mut().find(|r| row_key(r) == id) {
                        *saved = row;
                    } else {
                        live.rows.push(row);
                    }
                }
                let msg = format!("已批量更新 {count} 项配置");
                live.message = Some(msg.clone());
                toast_event = Some((msg, false));
            }
            Update::LocalPlugins(local) => {
                let changed = live.local_plugins.as_ref().is_some_and(|prev| {
                    local_plugins_fingerprint(prev) != local_plugins_fingerprint(&local)
                });
                if changed {
                    clear_plugin_ui_and_meta_caches(live);
                }
                crate::agent_labels::sync_from_local_plugins(&local);
                live.local_plugins = Some(local);
            }
            Update::RemoteCatalog(remote) => {
                crate::agent_labels::sync_from_remote_catalog(&remote);
                live.remote_catalog = Some(remote);
            }
            Update::CatalogIcons(icons) => {
                if let Some(remote) = &mut live.remote_catalog {
                    remote.icons = icons;
                }
            }
            Update::CatalogSyncing(syncing) => live.catalog_syncing = syncing,
            Update::SafePluginUpdatesRunning(running) => live.batch_updating_plugins = running,
            Update::PluginUpdating {
                plugin_id,
                updating,
            } => {
                if updating {
                    live.updating_plugins.insert(plugin_id);
                } else {
                    live.updating_plugins.remove(&plugin_id);
                }
            }
            Update::Storage(stats) => live.storage = Some(stats),
            Update::Sync(sync) => live.sync = Some(sync),
            Update::GeneratedSyncKey(phrase) => live.generated_sync_key = Some(phrase),
            Update::DesktopPrefs(prefs) => {
                live.plugin_section = prefs.plugin_section;
                live.installed_plugin_category = prefs.installed_plugin_category;
                live.marketplace_plugin_category = prefs.marketplace_plugin_category;
                live.selected = prefs.selections.clone();
                let snapshot_prefs = prefs.clone();
                live.prefs = prefs;
                self.hydrate_prefs(&snapshot_prefs);
            }
            Update::Approval(dialog) => live.approval = Some(ApprovalModalState::Ready(dialog)),
            Update::InstallPreviewReady { request_id, dialog } => {
                let matches_inflight = matches!(
                    live.approval.as_ref(),
                    Some(ApprovalModalState::Loading(ctx)) if ctx.request_id == request_id
                );
                if matches_inflight {
                    live.approval = Some(ApprovalModalState::Ready(dialog));
                    live.status = Status::Ok;
                    live.message = None;
                }
            }
            Update::InstallPreviewFailed { request_id, error } => {
                let matched_ctx = match live.approval.as_ref() {
                    Some(ApprovalModalState::Loading(ctx)) if ctx.request_id == request_id => {
                        Some(ctx.clone())
                    }
                    _ => None,
                };
                if let Some(context) = matched_ctx {
                    live.approval = Some(ApprovalModalState::Failed {
                        context,
                        error: error.clone(),
                    });
                    live.status = Status::Error;
                    live.message = Some(error);
                }
            }
            Update::Agents(rows) => {
                live.agent_rows = rows;
                crate::agent_labels::sync_from_live_agent_rows(&live.agent_rows);
            }
            Update::GlobalRules(snap) => live.global_rules = snap,
            Update::AgentPendingChanges {
                plugin_id,
                fingerprint,
                has_changes,
            } => {
                live.agent_pending_changes
                    .insert(plugin_id, (fingerprint, has_changes));
            }
            Update::AgentSynced {
                plugin_id,
                snapshot,
            } => {
                live.agent_pending_changes.remove(&plugin_id);
                if let Some(r) = live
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
                self.pending_clipboard = Some((
                    command,
                    format!("已复制 {display_name} 启动命令（无明文密钥，可直接在任意终端运行）"),
                ));
            }
            Update::ExternalSkills(skills) => {
                self.external_skills = skills;
            }
            Update::ExternalSkillsLoading(loading) => {
                self.external_skills_loading = loading;
            }
            Update::SseConnected(connected) => {
                live.sse_connected = connected;
                if !connected {
                    live.usage.clear_inflight();
                } else {
                    let next_conn = InstanceConnectionState::from_safe_mode(
                        live.overview.as_ref().is_some_and(|o| o.status.safe_mode),
                    );
                    if live.active_workspace.is_local() {
                        live.local_connection = next_conn;
                    } else {
                        live.remote_connection = next_conn;
                        if let Some(id) = live.active_workspace.remote_id().map(str::to_string)
                            && let Some(srv) =
                                live.workspace_servers.iter_mut().find(|s| s.id == id)
                        {
                            srv.online = Some(true);
                        }
                    }
                    if live.status != Status::Ok {
                        recover_startup_connection_status(
                            &mut live.status,
                            &mut live.message,
                            live.overview.is_some(),
                        );
                    }
                }
            }
            Update::ProviderPluginInstalled { plugin_id } => {
                focus_installed_provider = Some(plugin_id);
            }
            Update::Notice(msg) => {
                if !matches!(live.approval, Some(ApprovalModalState::Loading(_))) {
                    live.approval = None;
                }
                live.pending_remove = None;
                live.status = Status::Ok;
                live.message = Some(msg.clone());
                toast_event = Some((msg, false));
            }
            Update::Error(message) => {
                if !crate::updater::is_ota_apply_in_progress() {
                    self.ota_restarting = false;
                }
                live.status = Status::Error;
                live.message = Some(message.clone());
                toast_event = Some((message, true));
            }
        }

        if let Some((msg, is_err)) = toast_event {
            self.push_toast(msg, is_err);
        }
        if let Some(plugin_id) = focus_installed_provider {
            self.models_ui.focus_provider_for_key_setup(plugin_id);
            self.navigate_to(crate::shell::PageId::Providers);
        }
    }

    pub fn save_session_on_close(&mut self, config_dir: &std::path::Path) {
        self.bounds_save_deadline = None;
        let (w, h, pos, maximized) = self.last_window_geometry;
        let apply_window = |window: &mut crate::prefs::WindowPrefs| {
            window.maximized = maximized;
            if !maximized && w >= size::MIN_WINDOW.0 && h >= size::MIN_WINDOW.1 {
                window.width = w;
                window.height = h;
                if let Some((x, y)) = pos {
                    window.x = Some(x);
                    window.y = Some(y);
                }
            }
        };
        if let Some(live) = &mut self.live {
            apply_window(&mut live.prefs.window);
            live.prefs.set_last_page(&self.page);
            live.prefs.last_scope = live.active_workspace.to_scope_key();
            let prefs = live.prefs.clone();
            let _ = prefs.save(config_dir);
            let _ = live.tx.send(Command::SaveDesktopPrefs(prefs));
            let _ = live.tx.send(Command::CloseForTray);
        } else {
            let mut prefs = crate::prefs::DesktopPrefs::load(config_dir).0;
            apply_window(&mut prefs.window);
            prefs.set_last_page(&self.page);
            let _ = prefs.save(config_dir);
        }
    }

    pub(in crate::ui) fn persist_prefs(&mut self) {
        let theme_preset = self.theme_preset;
        let appearance_mode = self.appearance_mode;
        let ui_font = self.ui_font.clone();
        let mono_font = self.mono_font.clone();
        let text_scale = self.text_scale;
        let reduce_motion = self.reduce_motion;
        let hide_accounts = self.hide_accounts;
        let sidebar_collapsed = self.sidebar_collapsed;
        let page = self.page.clone();
        if let Some(live) = &mut self.live {
            live.prefs.theme_preset = theme_preset;
            live.prefs.appearance_mode = appearance_mode;
            live.prefs.ui_font = ui_font;
            live.prefs.mono_font = mono_font;
            live.prefs.text_scale = text_scale;
            live.prefs.reduce_motion = reduce_motion;
            live.prefs.hide_accounts = hide_accounts;
            live.prefs.sidebar_collapsed = sidebar_collapsed;
            live.prefs.set_last_page(&page);
            live.prefs.plugin_section = live.plugin_section;
            live.prefs.installed_plugin_category = live.installed_plugin_category;
            live.prefs.marketplace_plugin_category = live.marketplace_plugin_category;
            live.prefs.last_scope = live.active_workspace.to_scope_key();
            live.prefs.selections = live.selected.clone();
            let _ = live.tx.send(Command::SaveDesktopPrefs(live.prefs.clone()));
        }
    }
}
