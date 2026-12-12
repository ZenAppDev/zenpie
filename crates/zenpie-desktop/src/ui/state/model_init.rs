//! `DesktopModel` 实时 / 离线演示初始化与数据集装载。

use std::collections::{BTreeMap, BTreeSet};

use zenpie_api::{
    McpConfigDto, ModelPolicyDto, NetworkConfigDto, ProtocolStatus, ProviderModelsResponse,
    ProviderQuotaResponse, RouterConfigDto, SearchConfigDto, SourceInfo, SyncStatus,
    WebSearchPolicyDto,
};

use super::helpers::current_unix_ms;
use super::{DesktopModel, PluginUiEntry, RuntimeConsoleTab, StoreMode, TraceFilter};
use crate::agent_sync::GlobalRulesSnapshot;
use crate::demo::{
    CapabilityEligibility, DemoDataset, DemoMode, PendingChangeKind, normalize_agent_id,
};
use crate::plugins::{LocalPluginsSnapshot, RemoteCatalogSnapshot};
use crate::prefs::DesktopPrefs;
use crate::ui::shell::NavTab;

impl DesktopModel {
    /// 创建空白实时模式状态模型（待后台 `session` 推送首帧快照填充）。
    pub fn new_live(initial_tab: NavTab) -> Self {
        Self {
            mode: StoreMode::Live,
            demo_now_ms: current_unix_ms(),
            sse_connected: false,
            quit_requested: false,
            last_error: None,
            active_tab: initial_tab,
            runtime_console_open: false,
            runtime_console_tab: RuntimeConsoleTab::Traces,
            focused_trace_request_id: None,
            nav_back_stack: Vec::new(),
            plugins_drawer_id: None,
            plugin_sources_drawer_open: false,
            plugin_catalog_drawer_open: false,
            install_preview_request_id: 0,
            install_preview_loading: None,
            last_applied_sync: None,
            synced_global_rules_content: String::new(),
            synced_rules_by_agent: BTreeMap::new(),
            default_agent_order: Vec::new(),
            selected_agent_id: None,
            models_drawer_pool: None,
            capabilities_selected_ids: Vec::new(),
            capabilities_selection_anchor: None,
            capabilities_drawer_open: false,
            sync_diff_modal: None,
            system_drawer: None,
            command_palette_open: false,
            pending_danger_confirm: None,
            toast: None,
            next_toast_id: 1,
            event_lit: BTreeMap::new(),
            prefs: DesktopPrefs::default(),
            trace_drawer_open: false,
            trace_filter: TraceFilter::All,
            expanded_trace_id: None,
            agents_probed_override: None,
            demo_unprobed_agents: Vec::new(),
            search_drawer_open: false,
            intake_drawer: None,
            advanced_routing_drawer_open: false,
            custom_provider_drawer: None,
            oauth_flow: None,
            sync_snapshot_export: None,
            sync_snapshot_import_status: None,
            selected_log_level: None,
            log_search_query: String::new(),
            selected_plugin_ui_id: None,
            sync_drift_path: None,
            sync_drift_skip_paths: BTreeSet::new(),
            sync_drift_overwrite_paths: BTreeSet::new(),
            intake_origin_agent: None,
            focus_intake_tab: None,
            newly_added_highlight_id: None,
            system_drawer_instant_swap: false,
            queued_paste_payload: None,
            gateway_status: None,
            agents: Vec::new(),
            local_agent_ids: Vec::new(),
            capability_plugins: Vec::new(),
            provider_descriptors: Vec::new(),
            provider_capabilities: Vec::new(),
            provider_models: ProviderModelsResponse::default(),
            provider_models_refreshing: false,
            detailed_models: Vec::new(),
            keypools: Vec::new(),
            key_meta: BTreeMap::new(),
            provider_quotas: ProviderQuotaResponse::default(),
            provider_quotas_loading: false,
            mcp_servers: Vec::new(),
            mcp_config: McpConfigDto::default(),
            mcp_search: SearchConfigDto::default(),
            web_search_policy: WebSearchPolicyDto::default(),
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            skills: Vec::new(),
            matrix_rows: Vec::new(),
            synced_assignments: BTreeMap::new(),
            synced_policies: BTreeMap::new(),
            pending_assignments: Vec::new(),
            eligibility: CapabilityEligibility::default(),
            protocol_status: ProtocolStatus::default(),
            pipeline_status: None,
            model_policy: ModelPolicyDto::default(),
            router_config: RouterConfigDto::default(),
            router_settings: serde_json::Value::Null,
            provider_std_settings: serde_json::Value::Null,
            global_rules: GlobalRulesSnapshot::default(),
            raw_traces: Vec::new(),
            trace_rows: Vec::new(),
            seen_trace_ids: BTreeSet::new(),
            pending_orrery_routes: Vec::new(),
            next_route_seq: 1,
            local_plugins: LocalPluginsSnapshot::default(),
            local_plugins_loaded: false,
            remote_catalog: RemoteCatalogSnapshot::default(),
            plugin_sources: Vec::new(),
            catalog_syncing: false,
            pending_approval: None,
            plugin_ui_cache: BTreeMap::new(),
            network_config: NetworkConfigDto::default(),
            network_testing: false,
            probing: BTreeSet::new(),
            network_test_result: None,
            log_files: Vec::new(),
            log_tail_loading: false,
            log_tail: None,
            logs: Vec::new(),
            storage: None,
            sync_status: SyncStatus::default(),
            generated_sync_key: None,
            peers: Vec::new(),
            api_keys: Vec::new(),
            admin_keys: Vec::new(),
            zone_profiles: Vec::new(),
            issued_key_banner: None,
            autostart: false,
            ota: None,
            install_info: None,
            demo_previews: BTreeMap::new(),
            demo_rollback_snapshots: BTreeMap::new(),
            demo_snapshot_seq: 1,
            demo_quota_refresh_seq: 0,
            demo_mcp_registry: Vec::new(),
            demo_skills_search: Vec::new(),
            demo_sample_skill_review: None,
            demo_sample_approval: None,
            demo_sync_snapshot_json: String::new(),
            demo_drift_paths: BTreeMap::new(),
        }
    }

    /// 按 [`DemoMode`] 构建完整离线演示状态模型（零网关连接）。
    pub fn from_demo(mode: DemoMode, initial_tab: NavTab) -> Self {
        Self::from_demo_dataset(DemoDataset::for_mode(mode), initial_tab)
    }

    /// 构建首次启动「尚未探测本机 Agent」态的离线演示状态模型（用于验收与单测首屏探测引导流程）。
    pub fn new_demo_unprobed(mode: DemoMode) -> Self {
        let mut model = Self::from_demo(mode, NavTab::Workbench);
        model.prefs.agents_probed = false;
        model.agents_probed_override = Some(false);
        model.demo_unprobed_agents = std::mem::take(&mut model.agents);
        model.local_agent_ids.clear();
        model.selected_agent_id = None;
        model.recompute_pending_assignments();
        model
    }

    /// 从任意 [`DemoDataset`]（如 `normal` / `worst_case` / `empty` / `single_item`）初始化离线演示模型。
    pub fn from_demo_dataset(dataset: DemoDataset, initial_tab: NavTab) -> Self {
        let trace_rows = dataset.to_trace_rows();
        let seen_trace_ids: BTreeSet<String> = dataset
            .traces
            .iter()
            .map(|t| t.request_id.clone())
            .collect();
        let local_agent_ids: Vec<String> =
            dataset.agents.iter().map(|a| a.agent_id.clone()).collect();
        let selected_agent_id = dataset
            .agents
            .iter()
            .find(|a| a.is_managed())
            .or_else(|| dataset.agents.first())
            .map(|a| a.agent_id.clone());

        // 从 DemoDataset 初始 matrix_rows 与 pending_assignments 反推各 Agent 已落盘基线
        let mut synced_assignments = BTreeMap::new();
        let mut synced_policies = BTreeMap::new();
        for agent in &dataset.agents {
            let norm_agent = normalize_agent_id(&agent.agent_id);
            synced_policies.insert(norm_agent.clone(), agent.policy.clone());
            for row in &dataset.matrix_rows {
                if !dataset
                    .eligibility
                    .check(&norm_agent, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let desired = row.assignment.visible_to(Some(&norm_agent));
                let pending = dataset.pending_assignments.iter().find(|p| {
                    normalize_agent_id(&p.agent_id) == norm_agent
                        && p.capability == row.capability
                        && p.tool_id == row.assignment.id
                });
                let synced = match pending.map(|p| p.kind) {
                    Some(PendingChangeKind::Write) => false,
                    Some(PendingChangeKind::Remove) => true,
                    None => desired,
                };
                synced_assignments.insert(
                    (
                        norm_agent.clone(),
                        row.capability,
                        row.assignment.id.clone(),
                    ),
                    synced,
                );
            }
        }

        let mut model = Self::new_live(initial_tab);
        model.mode = StoreMode::Demo(dataset.mode);
        model.demo_now_ms = dataset.now_ms;
        model.sse_connected = true;
        model.prefs.agents_probed = true;
        model.selected_agent_id = selected_agent_id;
        model.gateway_status = Some(dataset.gateway_status);
        model.default_agent_order = dataset.agents.iter().map(|a| a.agent_id.clone()).collect();
        model.agents = dataset.agents;
        model.synced_global_rules_content = model.global_rules.content.clone();
        model.synced_rules_by_agent = model
            .agents
            .iter()
            .map(|a| (a.agent_id.clone(), model.global_rules.content.clone()))
            .collect();
        model.local_agent_ids = local_agent_ids;
        model.provider_capabilities = dataset.providers;
        model.provider_models = dataset.provider_models;
        model.detailed_models = dataset.detailed_models;
        model.keypools = dataset.keypools;
        model.key_meta = dataset.key_meta;
        model.provider_quotas = dataset.provider_quotas;
        model.mcp_servers = dataset.mcp_servers;
        model.mcp_search = dataset.mcp_config.search.clone();
        model.mcp_config = dataset.mcp_config;
        model.web_search_policy = WebSearchPolicyDto {
            mode: model
                .gateway_status
                .as_ref()
                .map_or(Default::default(), |g| g.web_search_mode),
            ..Default::default()
        };
        model.skills = dataset.skills;
        model.matrix_rows = dataset.matrix_rows;
        model.synced_assignments = synced_assignments;
        model.synced_policies = synced_policies;
        model.eligibility = dataset.eligibility;
        model.protocol_status = dataset.protocol_status;
        model.model_policy = dataset.model_policy;
        model.router_config = dataset.router_config;
        model.provider_std_settings = dataset.provider_std_settings;
        model.raw_traces = dataset.traces;
        model.trace_rows = trace_rows;
        model.seen_trace_ids = seen_trace_ids;
        model.local_plugins = dataset.local_plugins;
        model.local_plugins_loaded = true;
        model.remote_catalog = dataset.remote_catalog;
        model.plugin_sources = match dataset.mode {
            DemoMode::Empty => Vec::new(),
            DemoMode::Normal | DemoMode::Single => vec![SourceInfo {
                id: "official".into(),
                name: "ZenPie 官方插件库".into(),
                repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
                index_url:
                    "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json"
                        .into(),
                enabled: true,
            }],
            DemoMode::WorstCase => vec![
                SourceInfo {
                    id: "official".into(),
                    name: "ZenPie 官方插件库".into(),
                    repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
                    index_url:
                        "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json"
                            .into(),
                    enabled: true,
                },
                SourceInfo {
                    id: "corp-internal-mirror".into(),
                    name: "企业内网插件镜像".into(),
                    repository:
                        "https://git.enterprise-gateway-east-01.internal.example.com/platform/zenpie-plugins"
                            .into(),
                    index_url:
                        "https://git.enterprise-gateway-east-01.internal.example.com/platform/zenpie-plugins/raw/main/registry.json"
                            .into(),
                    enabled: true,
                },
            ],
        };
        model.plugin_ui_cache = dataset
            .demo_plugin_ui
            .into_iter()
            .map(|(plugin_id, (describe, status_view))| {
                (
                    plugin_id,
                    PluginUiEntry {
                        loading: false,
                        describe: Some(describe),
                        status_view,
                        error: None,
                    },
                )
            })
            .collect();
        model.peers = dataset.peers;
        model.api_keys = dataset.api_keys;
        model.admin_keys = dataset.admin_keys;
        model.zone_profiles = dataset.zone_profiles;
        model.log_files = dataset.log_files;
        model.logs = dataset.logs;
        model.storage = dataset.storage;
        model.network_config = dataset.network_config;
        model.sync_status = dataset.sync_status;
        model.generated_sync_key = dataset.demo_sync_ssh_pubkey;
        model.demo_previews = dataset.previews;
        model.demo_mcp_registry = dataset.demo_mcp_registry;
        model.demo_skills_search = dataset.demo_skills_search;
        model.demo_sample_skill_review = dataset.demo_sample_skill_review;
        model.demo_sample_approval = dataset.sample_approval;
        model.demo_sync_snapshot_json = dataset.demo_sync_snapshot_json;
        model.demo_drift_paths = dataset.demo_drift_paths;
        model.recompute_pending_assignments();
        model
    }
}
