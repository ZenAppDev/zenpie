//! 实时运行态数据模型（`LiveMatrix`）、后台会话 `cpui::Waker` 订阅与窗口几何持久化。

mod appearance;
mod helpers;
mod navigation;
mod preview_fixture;
#[cfg(test)]
mod remote_workspace_tests;
#[cfg(test)]
mod tests;
pub(in crate::ui) mod usage_state;

pub(in crate::ui) use appearance::FontDownloadOutcome;
#[cfg(test)]
use helpers::OTA_DOWNLOADING_MESSAGE;
pub use helpers::{
    APPLIED_NOTICE_AUTO_DISMISS, DiffKind, DiffLine, TOAST_AUTO_DISMISS, compact_host_port,
    format_bytes, format_synced_ago, pipeline_status_to_config, unified_diff_lines,
};
pub(in crate::ui) use helpers::{
    OTA_CHECKING_MESSAGE, PaletteAction, PaletteItem, RowKey, apply_ota_update,
    dismiss_applied_ota_hint, filter_palette_items, is_applied_update_hint,
    recover_startup_connection_status, row_key,
};
use helpers::{initial_cli_install_info, initial_install_info};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::Ui;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpServerInfo, McpServerTestResult,
    ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, PeerInfo, PipelineStatus,
    PluginUiDescribe, PoolStatus, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaResponse, ReflectedToolInfo, RouterConfigDto,
    RouterStatus, StatusView, StorageStats, SyncStatus, WebSearchPolicyDto, ZoneProfile,
};

use super::ShellView;
use super::protocol::{ProtocolCatalogMeta, ProtocolSnippetsMeta};
use crate::agent_sync::GlobalRulesSnapshot;
use crate::cli_install::CliInstallInfo;
use crate::federation::TraceRow;
use crate::hub::CustomProviderPresetsMeta;
use crate::matrix::MatrixRow;
use crate::matrix::catalog::McpCuratedCatalogMeta;
use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
use crate::pages::Status;
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
    RemoveConfirmModel,
};
use crate::prefs::DesktopPrefs;
use crate::session::{
    self, Command, InstanceConnectionState, IssuedKeyBanner, LiveAgentRow, LiveOverview,
    OtaSnapshot, RemoteProbeReport, Update, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::size;
use crate::win_install::InstallInfo;

/// 预览弹窗处于加载中或失败态时的本地已知上下文（点击即开骨架屏与失败重试共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct ApprovalLoadingContext {
    pub(in crate::ui) request_id: u64,
    pub(in crate::ui) plugin_id: String,
    pub(in crate::ui) display_name: String,
    pub(in crate::ui) description: Option<String>,
    pub(in crate::ui) target_version: Option<String>,
    pub(in crate::ui) source: Option<String>,
    pub(in crate::ui) host: PluginHost,
}

/// 插件安装/更新权限确认弹窗状态机：加载骨架屏 -> 权限核验就绪 / 失败可重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum ApprovalModalState {
    Loading(ApprovalLoadingContext),
    Ready(ApprovalDialogModel),
    Failed {
        context: ApprovalLoadingContext,
        error: String,
    },
}

#[derive(Debug)]
pub(in crate::ui) struct LiveMatrix {
    pub(in crate::ui) tx: UnboundedSender<Command>,
    pub(in crate::ui) active_workspace: WorkspaceTarget,
    pub(in crate::ui) local_inference_url: String,
    pub(in crate::ui) local_connection: InstanceConnectionState,
    pub(in crate::ui) local_version: Option<String>,
    pub(in crate::ui) remote_connection: InstanceConnectionState,
    pub(in crate::ui) workspace_servers: Vec<WorkspaceServerSummary>,
    pub(in crate::ui) remote_probe_testing: bool,
    pub(in crate::ui) remote_probe_result: Option<Result<RemoteProbeReport, String>>,
    pub(in crate::ui) probing_servers: BTreeSet<String>,
    pub(in crate::ui) remote_connect_busy: bool,
    pub(in crate::ui) remote_connect_result: Option<Result<String, String>>,
    pub(in crate::ui) rows: Vec<MatrixRow>,
    pub(in crate::ui) agents: Vec<String>,
    pub(in crate::ui) selected: BTreeMap<String, String>,
    pub(in crate::ui) drafts: BTreeMap<RowKey, MatrixRow>,
    pub(in crate::ui) overview: Option<LiveOverview>,
    pub(in crate::ui) keypools: Vec<PoolStatus>,
    pub(in crate::ui) providers: Vec<ProviderDescriptorInfo>,
    pub(in crate::ui) provider_capabilities: Vec<ProviderCapabilityInfo>,
    pub(in crate::ui) provider_models: ProviderModelsResponse,
    pub(in crate::ui) model_policy: ModelPolicyDto,
    pub(in crate::ui) web_search_policy: WebSearchPolicyDto,
    pub(in crate::ui) detailed_models: Vec<InferenceModelItem>,
    pub(in crate::ui) provider_models_refreshing: bool,
    pub(in crate::ui) models_tab: usize,
    pub(in crate::ui) mcp_servers: Vec<McpServerInfo>,
    pub(in crate::ui) reflected_tools: Vec<ReflectedToolInfo>,
    pub(in crate::ui) mcp_settings: serde_json::Value,
    pub(in crate::ui) mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub(in crate::ui) pending_delete_mcp: Option<String>,
    pub(in crate::ui) router_settings: serde_json::Value,
    pub(in crate::ui) router_config: RouterConfigDto,
    pub(in crate::ui) router_status: Option<RouterStatus>,
    pub(in crate::ui) provider_std_settings: serde_json::Value,
    pub(in crate::ui) peers: Vec<PeerInfo>,
    pub(in crate::ui) api_keys: Vec<KeySummary>,
    pub(in crate::ui) admin_keys: Vec<KeySummary>,
    pub(in crate::ui) zone_profiles: Vec<ZoneProfile>,
    pub(in crate::ui) issued_key: Option<IssuedKeyBanner>,
    pub(in crate::ui) logs: Vec<LogEntry>,
    pub(in crate::ui) log_files: Vec<LogFileInfo>,
    pub(in crate::ui) selected_log_file: Option<String>,
    pub(in crate::ui) log_tail_content: String,
    pub(in crate::ui) log_tail_loading: bool,
    pub(in crate::ui) traces: Vec<TraceRow>,
    pub(in crate::ui) selected_trace_id: Option<String>,
    pub(in crate::ui) usage: usage_state::LiveUsageState,
    pub(in crate::ui) network_config: NetworkConfigDto,
    pub(in crate::ui) network_config_seq: u64,
    pub(in crate::ui) network_test_result: Option<Result<NetworkTestResultDto, String>>,
    pub(in crate::ui) network_testing: bool,
    pub(in crate::ui) provider_quotas: Option<ProviderQuotaResponse>,
    pub(in crate::ui) provider_quotas_fetched_at: Option<u64>,
    pub(in crate::ui) provider_quotas_loading: bool,
    pub(in crate::ui) sse_connected: bool,
    pub(in crate::ui) usage_last_refreshed: Option<u64>,
    pub(in crate::ui) pipeline: PipelineStatus,
    pub(in crate::ui) protocol: ProtocolStatus,
    pub(in crate::ui) log_filter: usize,
    pub(in crate::ui) autostart: bool,
    pub(in crate::ui) ota: Option<OtaSnapshot>,
    pub(in crate::ui) local_plugins: Option<LocalPluginsSnapshot>,
    pub(in crate::ui) remote_catalog: Option<RemoteCatalogSnapshot>,
    pub(in crate::ui) catalog_syncing: bool,
    pub(in crate::ui) batch_updating_plugins: bool,
    pub(in crate::ui) updating_plugins: BTreeSet<String>,
    pub(in crate::ui) storage: Option<StorageStats>,
    pub(in crate::ui) sync: Option<SyncStatus>,
    pub(in crate::ui) generated_sync_key: Option<String>,
    pub(in crate::ui) prefs: DesktopPrefs,
    pub(in crate::ui) plugin_section: PluginSection,
    pub(in crate::ui) installed_plugin_category: PluginCategory,
    pub(in crate::ui) marketplace_plugin_category: PluginCategory,
    pub(in crate::ui) snapshot_loaded: bool,
    pub(in crate::ui) pending_focus_agent: Option<String>,
    pub(in crate::ui) mcp_enabled: bool,
    pub(in crate::ui) skills_enabled: bool,
    pub(in crate::ui) plugin_ui_cache: BTreeMap<String, PluginUiDescribe>,
    pub(in crate::ui) plugin_status_views: BTreeMap<String, StatusView>,
    pub(in crate::ui) plugin_ui_loading: BTreeSet<String>,
    pub(in crate::ui) plugin_ui_errors: BTreeMap<String, String>,
    pub(in crate::ui) plugin_action_results: BTreeMap<(String, String), serde_json::Value>,
    pub(in crate::ui) plugin_action_latest: BTreeMap<String, (String, serde_json::Value)>,
    pub(in crate::ui) plugin_action_running: BTreeMap<String, String>,
    pub(in crate::ui) mcp_curated_meta: McpCuratedCatalogMeta,
    pub(in crate::ui) mcp_curated_meta_plugin: Option<String>,
    pub(in crate::ui) skills_curated_meta: SkillsCuratedCatalogMeta,
    pub(in crate::ui) skills_curated_meta_plugin: Option<String>,
    pub(in crate::ui) protocol_catalog: Option<ProtocolCatalogMeta>,
    pub(in crate::ui) protocol_snippets: Option<ProtocolSnippetsMeta>,
    pub(in crate::ui) protocol_meta_plugin: Option<String>,
    pub(in crate::ui) custom_provider_presets: Option<CustomProviderPresetsMeta>,
    pub(in crate::ui) custom_provider_presets_plugin: Option<String>,
    pub(in crate::ui) meta_requests_sent: std::sync::Mutex<BTreeSet<String>>,
    pub(in crate::ui) install_info: InstallInfo,
    pub(in crate::ui) cli_install_info: CliInstallInfo,
    pub(in crate::ui) cli_install_busy: bool,
    pub(in crate::ui) approval: Option<ApprovalModalState>,
    pub(in crate::ui) approval_request_seq: u64,
    pub(in crate::ui) pending_remove: Option<RemoveConfirmModel>,
    pub(in crate::ui) agent_rows: Vec<LiveAgentRow>,
    pub(in crate::ui) global_rules: GlobalRulesSnapshot,
    pub(in crate::ui) agent_preview: Option<(String, zenpie_agent::Preview)>,
    pub(in crate::ui) agent_pending_changes: BTreeMap<String, (u64, bool)>,
    pub(in crate::ui) status: Status,
    pub(in crate::ui) message: Option<String>,
}

impl ShellView {
    /// Attach CPUI's [`cpui::Waker`] so every background session update wakes `App::update` with zero polling.
    pub fn attach_waker(&mut self, waker: cpui::Waker) {
        if let Ok(mut guard) = self.wake_slot.write() {
            *guard = Some(waker.clone());
        }
        waker.wake();
    }

    /// Take a pending quit request issued by the background session (e.g. OTA restart).
    pub fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.pending_quit)
    }

    /// Push a floating toast notification into the pending CPUI toast queue.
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

    /// 连接本地服务，通过纯事件驱动 SSE + `cpui::Waker` 订阅能力分配、插件管理、远程工作区与实时监控。
    pub fn connect_local(&mut self) {
        let (tx, updates) = session::connect_with_waker_and_ui_busy(
            Arc::clone(&self.wake_slot),
            Arc::clone(&self.ui_busy),
        );
        self.updates_rx = Some(updates);
        self.capabilities.clear();
        self.live = Some(LiveMatrix {
            tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: "http://127.0.0.1:3625".into(),
            local_connection: InstanceConnectionState::Connecting,
            local_version: None,
            remote_connection: InstanceConnectionState::Connecting,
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
            provider_models: ProviderModelsResponse::default(),
            model_policy: ModelPolicyDto::default(),
            web_search_policy: WebSearchPolicyDto::default(),
            detailed_models: vec![],
            provider_models_refreshing: false,
            models_tab: usize::from(self.page == crate::shell::PageId::Routing),
            mcp_servers: vec![],
            reflected_tools: vec![],
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: serde_json::Value::Null,
            router_config: RouterConfigDto::default(),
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
            usage: usage_state::LiveUsageState::default(),
            network_config: NetworkConfigDto::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_fetched_at: None,
            provider_quotas_loading: false,
            sse_connected: false,
            usage_last_refreshed: None,
            pipeline: PipelineStatus::default(),
            protocol: ProtocolStatus::default(),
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
            prefs: DesktopPrefs::default(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: false,
            pending_focus_agent: None,
            mcp_enabled: false,
            skills_enabled: false,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            plugin_action_latest: BTreeMap::new(),
            plugin_action_running: BTreeMap::new(),
            mcp_curated_meta: McpCuratedCatalogMeta::default(),
            mcp_curated_meta_plugin: None,
            skills_curated_meta: SkillsCuratedCatalogMeta::default(),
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
            global_rules: GlobalRulesSnapshot::default(),
            agent_preview: None,
            agent_pending_changes: BTreeMap::new(),
            status: Status::Idle,
            message: Some("正在连接本地服务…".into()),
        });
        self.rebuild_nav();
        self.on_page_entered();
    }

    /// Drain all pending background updates (session channel, font downloads, timers).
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
        if let Some(deadline) = self.ota_hint_deadline
            && now >= deadline
        {
            self.ota_hint_deadline = None;
            if dismiss_applied_ota_hint(&mut self.ota_hint) {
                changed = true;
            }
        }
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
                    live.overview = None;
                    if !live.active_workspace.is_local() {
                        live.remote_connection = live
                            .active_remote_server()
                            .and_then(|s| s.online)
                            .map_or(InstanceConnectionState::Connecting, |online| {
                                if online {
                                    InstanceConnectionState::Running
                                } else {
                                    InstanceConnectionState::Disconnected
                                }
                            });
                    }
                    live.rows.clear();
                    live.agents.clear();
                    live.selected.clear();
                    live.drafts.clear();
                    live.overview = None;
                    live.snapshot_loaded = false;
                    live.mcp_enabled = false;
                    live.skills_enabled = false;
                    self.capabilities.clear();
                    live.keypools.clear();
                    live.providers.clear();
                    live.provider_capabilities.clear();
                    live.provider_models = ProviderModelsResponse::default();
                    live.detailed_models.clear();
                    live.provider_models_refreshing = false;
                    live.mcp_servers.clear();
                    live.reflected_tools.clear();
                    live.mcp_settings = serde_json::Value::Null;
                    live.mcp_test_results.clear();
                    live.pending_delete_mcp = None;
                    live.router_settings = serde_json::Value::Null;
                    live.router_config = RouterConfigDto::default();
                    live.router_status = None;
                    live.provider_std_settings = serde_json::Value::Null;
                    live.peers.clear();
                    live.api_keys.clear();
                    live.admin_keys.clear();
                    live.zone_profiles.clear();
                    live.issued_key = None;
                    live.logs.clear();
                    live.log_files.clear();
                    live.selected_log_file = None;
                    live.log_tail_content.clear();
                    live.log_tail_loading = false;
                    live.traces.clear();
                    live.selected_trace_id = None;
                    live.network_config = NetworkConfigDto::default();
                    live.network_testing = false;
                    live.network_test_result = None;
                    live.provider_quotas = None;
                    live.provider_quotas_fetched_at = None;
                    live.provider_quotas_loading = false;
                    live.local_plugins = None;
                    live.storage = None;
                    live.sync = None;
                    live.plugin_ui_cache.clear();
                    live.plugin_status_views.clear();
                    live.plugin_ui_loading.clear();
                    live.plugin_ui_errors.clear();
                    live.plugin_action_results.clear();
                    live.plugin_action_latest.clear();
                    live.plugin_action_running.clear();
                    live.batch_updating_plugins = false;
                    live.updating_plugins.clear();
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
                    live.approval = None;
                    live.pending_remove = None;
                    live.agent_rows.clear();
                    live.agent_preview = None;
                    live.agent_pending_changes.clear();
                    live.usage = usage_state::LiveUsageState::default();
                    crate::ui::agents::reset_agents_ui_for_workspace_switch();
                    self.clear_plugin_inspector();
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
            }
            Update::ProviderQuotasLoading(loading) => live.provider_quotas_loading = loading,
            Update::Pipeline(pipeline) => live.pipeline = pipeline,
            Update::Protocol(protocol) => live.protocol = protocol,
            Update::Autostart(enabled) => live.autostart = enabled,
            Update::Ota(ota) => {
                if !matches!(ota.state, zenpie_x::ota::UpdateState::Ready(_))
                    && !crate::updater::is_ota_apply_in_progress()
                {
                    self.ota_restarting = false;
                }
                let prev_hint = self.ota_hint.clone();
                apply_ota_update(&mut self.ota_hint, &mut live.message, &mut live.ota, ota);
                if self.ota_hint != prev_hint
                    && self.ota_hint.as_deref().is_some_and(is_applied_update_hint)
                {
                    self.ota_hint_deadline = Some(Instant::now() + APPLIED_NOTICE_AUTO_DISMISS);
                }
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
                let snaps: BTreeMap<String, String> = live
                    .agent_rows
                    .iter()
                    .filter_map(|r| {
                        r.last_snapshot
                            .as_ref()
                            .map(|s| (r.plugin_id.clone(), s.clone()))
                    })
                    .collect();
                live.agent_rows = rows
                    .into_iter()
                    .map(|mut r| {
                        if r.last_snapshot.is_none() {
                            r.last_snapshot = snaps.get(&r.plugin_id).cloned();
                        }
                        r
                    })
                    .collect();
                crate::agent_labels::sync_from_live_agent_rows(&live.agent_rows);
            }
            Update::GlobalRules(snap) => live.global_rules = snap,
            Update::AgentPreview { plugin_id, preview } => {
                live.agent_preview = Some((plugin_id, preview));
            }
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
                live.agent_preview = None;
                live.agent_pending_changes.remove(&plugin_id);
                if let Some(r) = live
                    .agent_rows
                    .iter_mut()
                    .find(|r| r.plugin_id == plugin_id)
                {
                    r.last_snapshot = Some(snapshot);
                }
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

    /// Currently focused page identifier.
    pub fn current_page(&self) -> crate::shell::PageId {
        self.page.clone()
    }

    /// Persist geometry & prefs, drop transient page caches, and notify the local session before hiding to tray.
    pub fn prepare_hide_to_tray(&mut self) -> crate::shell::PageId {
        let (w, h, pos, maximized) = self.last_window_geometry;
        self.bounds_save_deadline = None;
        self.ota_hint_deadline = None;
        self.font_download_rx = None;
        self.downloading_fonts.clear();
        self.remote_sheet_open = false;
        self.pending_pairing_prefill = None;
        self.drop_window_subviews();
        if let Some(live) = &mut self.live {
            live.prefs.window.maximized = maximized;
            if !maximized && w >= size::MIN_WINDOW.0 && h >= size::MIN_WINDOW.1 {
                live.prefs.window.width = w;
                live.prefs.window.height = h;
                if let Some((x, y)) = pos {
                    live.prefs.window.x = Some(x);
                    live.prefs.window.y = Some(y);
                }
            }
        }
        self.persist_prefs();
        if let Some(live) = &self.live {
            let _ = live.tx.send(Command::CloseForTray);
        }
        self.updates_rx = None;
        self.page.clone()
    }

    pub(in crate::ui) fn persist_prefs(&mut self) {
        let theme_preset = self.theme_preset;
        let appearance_mode = self.appearance_mode;
        let accent = self.accent;
        let ui_font = self.ui_font.clone();
        let mono_font = self.mono_font.clone();
        let text_scale = self.text_scale;
        let close_to_tray = self.close_to_tray;
        let reduce_motion = self.reduce_motion;
        let hide_accounts = self.hide_accounts;
        let sidebar_collapsed = self.sidebar_collapsed;
        let page = self.page.clone();
        if let Some(live) = &mut self.live {
            live.prefs.theme_preset = theme_preset;
            live.prefs.appearance_mode = appearance_mode;
            live.prefs.accent = accent;
            live.prefs.ui_font = ui_font;
            live.prefs.mono_font = mono_font;
            live.prefs.text_scale = text_scale;
            live.prefs.close_to_tray = close_to_tray;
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
