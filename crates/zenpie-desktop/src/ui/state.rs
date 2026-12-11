//! 实时运行态数据模型（`LiveMatrix`）、后台会话订阅与窗口几何持久化。

mod appearance;
mod helpers;
mod navigation;
#[cfg(test)]
mod tests;

pub(in crate::ui) use helpers::*;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpServerInfo, McpServerTestResult,
    ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, PeerInfo, PipelineStatus,
    PluginUiDescribe, PoolStatus, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaResponse, RouterConfigDto, StatusView, StorageStats,
    SyncStatus, WebSearchPolicyDto, ZoneProfile,
};
use zenpie_x::ota::UpdateState;

use super::*;
use crate::agent_sync::GlobalRulesSnapshot;
use crate::federation::TraceRow;
use crate::matrix::MatrixRow;
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, RemoteCatalogSnapshot, RemoveConfirmModel,
};
use crate::prefs::DesktopPrefs;
use crate::session::{
    self, Command, IssuedKeyBanner, LiveAgentRow, LiveOverview, OtaSnapshot, RemoteProbeReport,
    Update, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::win_install::InstallInfo;

/// 本机全局外部技能扫描缓存（存于 GPUI Global，避免耦合无关测试构造器）。
#[derive(Debug, Clone, Default)]
pub(super) struct ExternalSkillsState {
    pub(super) external_skills: Vec<zenpie_agent::ExternalSkill>,
    pub(super) external_skills_loading: bool,
}

impl Global for ExternalSkillsState {}

#[derive(Debug)]
pub(super) struct LiveMatrix {
    pub(super) tx: UnboundedSender<Command>,
    pub(super) active_workspace: WorkspaceTarget,
    pub(super) local_inference_url: String,
    pub(super) workspace_servers: Vec<WorkspaceServerSummary>,
    pub(super) remote_probe_testing: bool,
    pub(super) remote_probe_result: Option<Result<RemoteProbeReport, String>>,
    pub(super) remote_connect_busy: bool,
    pub(super) remote_connect_result: Option<Result<String, String>>,
    pub(super) rows: Vec<MatrixRow>,
    pub(super) agents: Vec<String>,
    pub(super) selected: BTreeMap<String, String>,
    pub(super) drafts: BTreeMap<RowKey, MatrixRow>,
    pub(super) skills_checked: BTreeSet<String>,
    pub(super) overview: Option<LiveOverview>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) providers: Vec<ProviderDescriptorInfo>,
    pub(super) provider_capabilities: Vec<ProviderCapabilityInfo>,
    pub(super) provider_models: ProviderModelsResponse,
    pub(super) model_policy: ModelPolicyDto,
    pub(super) web_search_policy: WebSearchPolicyDto,
    pub(super) detailed_models: Vec<InferenceModelItem>,
    pub(super) provider_models_refreshing: bool,
    pub(super) models_tab: usize,
    pub(super) mcp_servers: Vec<McpServerInfo>,
    pub(super) mcp_settings: serde_json::Value,
    pub(super) mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub(super) pending_delete_mcp: Option<String>,
    pub(super) router_settings: serde_json::Value,
    pub(super) router_config: RouterConfigDto,
    pub(super) provider_std_settings: serde_json::Value,
    pub(super) peers: Vec<PeerInfo>,
    pub(super) api_keys: Vec<KeySummary>,
    pub(super) admin_keys: Vec<KeySummary>,
    pub(super) zone_profiles: Vec<ZoneProfile>,
    pub(super) issued_key: Option<IssuedKeyBanner>,
    pub(super) logs: Vec<LogEntry>,
    pub(super) log_files: Vec<LogFileInfo>,
    pub(super) selected_log_file: Option<String>,
    pub(super) log_tail_content: String,
    pub(super) log_tail_loading: bool,
    pub(super) traces: Vec<TraceRow>,
    pub(super) selected_trace_id: Option<String>,
    pub(super) network_config: NetworkConfigDto,
    pub(super) network_config_seq: u64,
    pub(super) network_test_result: Option<Result<NetworkTestResultDto, String>>,
    pub(super) network_testing: bool,
    pub(super) provider_quotas: Option<ProviderQuotaResponse>,
    pub(super) provider_quotas_loading: bool,
    pub(super) sse_connected: bool,
    pub(super) usage_last_refreshed: Option<u64>,
    pub(super) pipeline: PipelineStatus,
    pub(super) protocol: ProtocolStatus,
    pub(super) log_filter: usize,
    pub(super) autostart: bool,
    pub(super) ota: Option<OtaSnapshot>,
    pub(super) local_plugins: Option<LocalPluginsSnapshot>,
    pub(super) remote_catalog: Option<RemoteCatalogSnapshot>,
    pub(super) catalog_syncing: bool,
    pub(super) storage: Option<StorageStats>,
    pub(super) sync: Option<SyncStatus>,
    pub(super) generated_sync_key: Option<String>,
    pub(super) prefs: DesktopPrefs,
    pub(super) plugin_section: PluginSection,
    pub(super) installed_plugin_category: PluginCategory,
    pub(super) marketplace_plugin_category: PluginCategory,
    pub(super) snapshot_loaded: bool,
    pub(super) pending_focus_agent: Option<String>,
    pub(super) pending_open_agents_md: bool,
    pub(super) mcp_enabled: bool,
    pub(super) skills_enabled: bool,
    pub(super) plugin_ui_cache: BTreeMap<String, PluginUiDescribe>,
    pub(super) plugin_status_views: BTreeMap<String, StatusView>,
    pub(super) plugin_ui_loading: BTreeSet<String>,
    pub(super) plugin_ui_errors: BTreeMap<String, String>,
    pub(super) plugin_action_results: BTreeMap<(String, String), serde_json::Value>,
    pub(super) install_info: InstallInfo,
    pub(super) approval: Option<ApprovalDialogModel>,
    pub(super) pending_remove: Option<RemoveConfirmModel>,
    pub(super) agent_rows: Vec<LiveAgentRow>,
    pub(super) global_rules: GlobalRulesSnapshot,
    pub(super) agent_preview: Option<(String, zenpie_agent::Preview)>,
    pub(super) status: Status,
    pub(super) message: Option<String>,
}

impl LiveMatrix {
    pub(super) fn current(&self, plugin: &str) -> Option<&MatrixRow> {
        let mut rows = self.rows.iter().filter(|r| r.plugin_id == plugin);
        self.selected
            .get(plugin)
            .and_then(|id| rows.clone().find(|r| &r.assignment.id == id))
            .or_else(|| rows.next())
    }

    pub(super) fn edit(&mut self, plugin: &str, change: impl FnOnce(&mut MatrixRow)) {
        if let Some(current) = self.current(plugin).cloned() {
            let draft = self.drafts.entry(row_key(&current)).or_insert(current);
            change(draft);
        }
    }

    pub(super) fn plugin_update_count(&self) -> usize {
        self.local_plugins.as_ref().map_or(0, |s| s.update_count)
    }

    pub(super) fn is_dirty(&self, saved: &MatrixRow) -> bool {
        self.drafts
            .get(&row_key(saved))
            .is_some_and(|draft| draft != saved)
    }

    pub(super) fn active_remote_server(&self) -> Option<&WorkspaceServerSummary> {
        let id = self.active_workspace.remote_id()?;
        self.workspace_servers.iter().find(|s| s.id == id)
    }
}

pub(super) const OTA_CHECKING_MESSAGE: &str = "正在检查客户端更新…";
const OTA_DOWNLOADING_MESSAGE: &str = "正在下载并校验更新包…";
const APPLIED_UPDATE_HINT_PREFIX: &str = "已更新到 v";

/// Duration after which a one-time post-update TopBar notice (`已更新到 vX.Y.Z`) auto-dismisses.
pub const APPLIED_NOTICE_AUTO_DISMISS: Duration = Duration::from_secs(8);
/// Duration after which floating Shell toast notifications auto-dismiss.
pub const TOAST_AUTO_DISMISS: Duration = Duration::from_secs(3);

pub(super) fn is_applied_update_hint(hint: &str) -> bool {
    hint.starts_with(APPLIED_UPDATE_HINT_PREFIX)
}

pub(super) fn dismiss_applied_ota_hint(ota_hint: &mut Option<String>) -> bool {
    if ota_hint.as_deref().is_some_and(is_applied_update_hint) {
        *ota_hint = None;
        true
    } else {
        false
    }
}

pub(super) fn recover_startup_connection_status(
    status: &mut Status,
    message: &mut Option<String>,
    has_overview: bool,
) {
    if *status == Status::Idle || (*status == Status::Error && !has_overview) {
        *message = None;
    }
    *status = Status::Ok;
}

pub(super) fn apply_ota_update(
    ota_hint: &mut Option<String>,
    live_message: &mut Option<String>,
    live_ota: &mut Option<OtaSnapshot>,
    ota: OtaSnapshot,
) {
    if let Some(hint) = &ota.topbar_hint {
        *ota_hint = Some(hint.clone());
    } else {
        let preserve_applied_notice = ota_hint.as_deref().is_some_and(is_applied_update_hint);
        if !preserve_applied_notice {
            *ota_hint = None;
        }
    }

    let clear_transient_message = match live_message.as_deref() {
        Some(OTA_CHECKING_MESSAGE) => !matches!(ota.state, UpdateState::Checking),
        Some(OTA_DOWNLOADING_MESSAGE) => !matches!(ota.state, UpdateState::Downloading { .. }),
        _ => false,
    };
    if clear_transient_message {
        *live_message = None;
    }

    *live_ota = Some(ota);
}

impl ShellView {
    /// 监听窗口尺寸、位置、最大化与系统深浅外观变更。
    pub fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        self.refresh_palette();
        self.sync_window_theme(window, cx);

        let sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.record_window_bounds(window, cx);
        });
        self.window_bounds_sub = Some(sub);

        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            let dark = matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            if this.system_is_dark != dark {
                this.system_is_dark = dark;
                if this.appearance_mode == AppearanceMode::System {
                    this.refresh_palette();
                    this.sync_window_theme(window, cx);
                    cx.notify();
                }
            }
        });
        self.window_appearance_sub = Some(appearance_sub);
    }

    fn record_window_bounds(&mut self, window: &Window, cx: &mut Context<Self>) {
        let wb = window.window_bounds();
        let (bounds, maximized) = match wb {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) => (b, true),
            WindowBounds::Fullscreen(b) => (b, true),
        };
        let w = f32::from(bounds.size.width).max(size::MIN_WINDOW.0);
        let h = f32::from(bounds.size.height).max(size::MIN_WINDOW.1);
        let x = f32::from(bounds.origin.x);
        let y = f32::from(bounds.origin.y);

        let Some(live) = &mut self.live else { return };
        let prev = &live.prefs.window;
        let unchanged = prev.maximized == maximized
            && (prev.width - w).abs() < 2.0
            && (prev.height - h).abs() < 2.0
            && prev.x.is_some_and(|px| (px - x).abs() < 2.0)
            && prev.y.is_some_and(|py| (py - y).abs() < 2.0);
        if unchanged {
            return;
        }
        live.prefs.window.maximized = maximized;
        if !maximized {
            live.prefs.window.width = w;
            live.prefs.window.height = h;
            live.prefs.window.x = Some(x);
            live.prefs.window.y = Some(y);
        }
        self.bounds_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |this, _| {
                this.persist_prefs();
            });
        }));
    }

    /// 连接本地服务，通过纯事件驱动 SSE 订阅能力分配、插件管理、远程工作区与实时监控。
    pub fn connect_local(&mut self, cx: &mut Context<Self>) {
        let (tx, mut updates) = session::connect();
        self.capabilities.clear();
        self.live = Some(LiveMatrix {
            tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: "http://127.0.0.1:3625".into(),
            workspace_servers: vec![],
            remote_probe_testing: false,
            remote_probe_result: None,
            remote_connect_busy: false,
            remote_connect_result: None,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            skills_checked: BTreeSet::new(),
            overview: None,
            keypools: vec![],
            providers: vec![],
            provider_capabilities: vec![],
            provider_models: ProviderModelsResponse::default(),
            model_policy: ModelPolicyDto::default(),
            web_search_policy: WebSearchPolicyDto::default(),
            detailed_models: vec![],
            provider_models_refreshing: false,
            models_tab: usize::from(self.page == PageId::Routing),
            mcp_servers: vec![],
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: serde_json::Value::Null,
            router_config: RouterConfigDto::default(),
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
            network_config: NetworkConfigDto::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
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
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: DesktopPrefs::default(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: false,
            pending_focus_agent: None,
            pending_open_agents_md: false,
            mcp_enabled: false,
            skills_enabled: false,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            install_info: initial_install_info(),
            approval: None,
            pending_remove: None,
            agent_rows: vec![],
            global_rules: GlobalRulesSnapshot::default(),
            agent_preview: None,
            status: Status::Idle,
            message: Some("正在连接本地服务…".into()),
        });
        self.rebuild_nav();
        self.on_page_entered();

        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.apply_session_update(update, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_session_update(&mut self, update: Update, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        match update {
            Update::WorkspaceState {
                active,
                local_inference_url,
                servers,
            } => {
                let changed = live.active_workspace != active;
                live.active_workspace = active;
                live.local_inference_url = local_inference_url;
                live.workspace_servers = servers;
                if changed {
                    live.selected_log_file = None;
                    live.log_tail_content.clear();
                    live.selected_trace_id = None;
                    live.plugin_action_results.clear();
                    self.clear_plugin_inspector();
                }
                self.rebuild_nav();
            }
            Update::RemoteProbeTesting(testing) => {
                live.remote_probe_testing = testing;
            }
            Update::RemoteProbeResult(res) => {
                live.remote_probe_result = Some(res);
            }
            Update::RemoteConnectBusy(busy) => {
                live.remote_connect_busy = busy;
            }
            Update::RemoteConnectResult(res) => {
                let succeeded = res.is_ok();
                live.remote_connect_result = Some(res);
                if succeeded {
                    self.remote_sheet_open = false;
                    self.pending_pairing_prefill = None;
                }
            }
            Update::Snapshot(caps, rows, agents) => {
                self.capabilities = caps;
                live.rows = rows;
                live.agents = agents;
                live.snapshot_loaded = true;
                recover_startup_connection_status(
                    &mut live.status,
                    &mut live.message,
                    live.overview.is_some(),
                );
                self.rebuild_nav();
            }
            Update::Overview(ov) => {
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
            Update::McpSettings(settings) => live.mcp_settings = settings,
            Update::McpServerTested(res) => {
                live.mcp_test_results.insert(res.id.clone(), res);
            }
            Update::RouterSettings(settings) => live.router_settings = settings,
            Update::RouterConfig(cfg) => live.router_config = cfg,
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
                let auto_file = (self.page == PageId::Logs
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
                live.selected_log_file = Some(file);
                live.log_tail_content = content;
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
            Update::PluginActionResult {
                plugin_id,
                action_id,
                result,
            } => {
                live.plugin_action_results
                    .insert((plugin_id, action_id), result);
            }
            Update::InstallInfo(info) => live.install_info = info,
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
                live.traces = traces;
                live.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
            }
            Update::ProviderQuotas(quotas) => live.provider_quotas = Some(quotas),
            Update::ProviderQuotasLoading(loading) => live.provider_quotas_loading = loading,
            Update::Pipeline(pipeline) => live.pipeline = pipeline,
            Update::Protocol(protocol) => live.protocol = protocol,
            Update::Autostart(enabled) => live.autostart = enabled,
            Update::Ota(ota) => {
                let prev_hint = self.ota_hint.clone();
                apply_ota_update(&mut self.ota_hint, &mut live.message, &mut live.ota, ota);
                if self.ota_hint != prev_hint
                    && self.ota_hint.as_deref().is_some_and(is_applied_update_hint)
                {
                    self.ota_hint_dismiss_pending = true;
                }
                self.ensure_ota_dismiss_timer(cx);
            }
            Update::QuitApp => cx.quit(),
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
                live.message = Some(format!("已批量更新 {count} 项配置"));
            }
            Update::LocalPlugins(local) => live.local_plugins = Some(local),
            Update::RemoteCatalog(remote) => live.remote_catalog = Some(remote),
            Update::CatalogSyncing(syncing) => live.catalog_syncing = syncing,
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
                self.hydrate_prefs(&snapshot_prefs, cx);
            }
            Update::Approval(dialog) => live.approval = Some(dialog),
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
            }
            Update::GlobalRules(snap) => live.global_rules = snap,
            Update::AgentPreview { plugin_id, preview } => {
                live.agent_preview = Some((plugin_id, preview));
            }
            Update::AgentSynced {
                plugin_id,
                snapshot,
            } => {
                live.agent_preview = None;
                if let Some(r) = live
                    .agent_rows
                    .iter_mut()
                    .find(|r| r.plugin_id == plugin_id)
                {
                    r.last_snapshot = Some(snapshot);
                }
            }
            Update::ZedCredentials(cred) => {
                let task = match cred.api_key {
                    Some(secret) => {
                        cx.write_credentials(&cred.api_url, "Bearer", secret.as_bytes())
                    }
                    None => cx.delete_credentials(&cred.api_url),
                };
                cx.spawn(async move |this, cx| {
                    if let Err(err) = task.await {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(live) = &mut this.live {
                                live.message = Some(format!(
                                    "同步 Zed 系统钥匙串失败（可在 Zed 设置中手动填入 AI 调用密钥）：{err}"
                                ));
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Update::ExternalSkills(skills) => {
                if cx.try_global::<ExternalSkillsState>().is_none() {
                    cx.set_global(ExternalSkillsState::default());
                }
                cx.global_mut::<ExternalSkillsState>().external_skills = skills;
            }
            Update::ExternalSkillsLoading(loading) => {
                if cx.try_global::<ExternalSkillsState>().is_none() {
                    cx.set_global(ExternalSkillsState::default());
                }
                cx.global_mut::<ExternalSkillsState>()
                    .external_skills_loading = loading;
            }
            Update::SseConnected(connected) => {
                live.sse_connected = connected;
                if connected && live.status != Status::Ok {
                    recover_startup_connection_status(
                        &mut live.status,
                        &mut live.message,
                        live.overview.is_some(),
                    );
                }
            }
            Update::Notice(msg) => {
                live.approval = None;
                live.pending_remove = None;
                live.status = Status::Ok;
                live.message = Some(msg);
            }
            Update::Error(message) => {
                live.status = Status::Error;
                live.message = Some(message);
            }
        }
        self.ensure_toast_dismiss_timer(cx);
    }

    pub fn current_page(&self) -> PageId {
        self.page.clone()
    }

    pub fn prepare_hide_to_tray(&mut self, window: &Window) -> PageId {
        let wb = window.window_bounds();
        let (bounds, maximized) = match wb {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) => (b, true),
            WindowBounds::Fullscreen(b) => (b, true),
        };
        let w = f32::from(bounds.size.width).max(size::MIN_WINDOW.0);
        let h = f32::from(bounds.size.height).max(size::MIN_WINDOW.1);
        let x = f32::from(bounds.origin.x);
        let y = f32::from(bounds.origin.y);

        self.bounds_save_task = None;
        self.ota_hint_dismiss_task = None;
        self.ota_hint_dismiss_pending = false;
        self.toast_dismiss_task = None;
        self.toast_last_text = None;
        self.font_download_task = None;
        self.downloading_fonts.clear();
        self.remote_sheet_open = false;
        self.pending_pairing_prefill = None;
        self.drop_window_subviews();
        if let Some(live) = &mut self.live {
            live.prefs.window.maximized = maximized;
            if !maximized {
                live.prefs.window.width = w;
                live.prefs.window.height = h;
                live.prefs.window.x = Some(x);
                live.prefs.window.y = Some(y);
            }
        }
        self.persist_prefs();
        if let Some(live) = &self.live {
            let _ = live.tx.send(Command::CloseForTray);
        }
        self.page.clone()
    }

    pub(super) fn persist_prefs(&mut self) {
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
