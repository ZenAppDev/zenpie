pub use desktop_widgets::ui::state::preview_fixture::*;

use super::helpers::{initial_cli_install_info, initial_install_info};
use super::{LiveMatrix, ShellView};
use crate::agent_sync::GlobalRulesSnapshot;
use crate::pages::Status;
use crate::prefs::DesktopPrefs;
use crate::session::{
    InstanceConnectionState, LiveOverview, OtaSnapshot, WorkspaceServerSummary, WorkspaceTarget,
};
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::updater::UpdatePreferences;
use desktop_widgets::ui::state::preview_fixture::data::{
    PREVIEW_NOW_SECS, preview_plugins, preview_providers, preview_router_and_protocol,
    preview_telemetry, s, sv,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_api::{
    KeySummary, ModelPolicyDto, NetworkConfigDto, NetworkZone, PeerInfo, Status as GatewayStatus,
    StorageStats, SyncConfigDto, SyncStatus, WebSearchMode, WebSearchPolicyDto, ZoneProfile,
};
use zenpie_x::ota::UpdateState;

impl ShellView {
    pub fn with_preview_live(mut self) -> Self {
        let (tx, _rx) = unbounded_channel();
        let (agents, agent_rows) = preview_agents();
        let (rows, mcp_servers, reflected_tools) = preview_matrix_rows();
        let prov = preview_providers();
        let (router_config, protocol, pipeline) = preview_router_and_protocol();
        let tel = preview_telemetry();
        let (local_plugins, remote_catalog) = preview_plugins();

        let workspace_servers = vec![WorkspaceServerSummary {
            id: s("corp-gpu"),
            name: s("内网算力节点"),
            zone: NetworkZone::Intranet,
            env: Some(s("prod")),
            inference_url: s("http://10.20.0.18:3625"),
            admin_url: Some(s("http://10.20.0.18:3626")),
            manageable: true,
            online: Some(true),
            latency_ms: Some(14),
            version: Some(s(env!("CARGO_PKG_VERSION"))),
            last_error: None,
        }];

        let peers = vec![PeerInfo {
            id: s("corp-gpu"),
            name: s("内网算力节点"),
            instance_id: Some(s("inst_corp_gpu_01")),
            zone: NetworkZone::Intranet,
            env: Some(s("prod")),
            inference_url: s("http://10.20.0.18:3625"),
            admin_url: Some(s("http://10.20.0.18:3626")),
            ..PeerInfo::default()
        }];

        let api_keys = vec![
            KeySummary {
                id: s("key_claude_local"),
                label: s("Claude Code 本地调用"),
                agent: Some(s("claude")),
                allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
                ..KeySummary::default()
            },
            KeySummary {
                id: s("key_codex_local"),
                label: s("Codex CLI 本地调用"),
                agent: Some(s("codex")),
                allowed_zones: vec![NetworkZone::Local],
                ..KeySummary::default()
            },
        ];

        let admin_keys = vec![KeySummary {
            id: s("adm_desktop"),
            label: s("桌面客户端主控密钥"),
            ..KeySummary::default()
        }];

        let zone_profiles = vec![ZoneProfile {
            id: s("corp-intranet"),
            label: s("公司仓库 · 仅内网"),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
            allowed_envs: sv(&["prod"]),
        }];

        let overview = LiveOverview {
            status: GatewayStatus {
                version: s(env!("CARGO_PKG_VERSION")),
                instance_id: s("inst_local_preview"),
                zone: NetworkZone::Local,
                inference_addr: s("127.0.0.1:3625"),
                admin_addr: s("127.0.0.1:3626"),
                uptime_secs: 7_420,
                mcp_enabled: true,
                router_enabled: true,
                ..GatewayStatus::default()
            },
            agent_count: 3,
            pool_count: prov.keypools.len(),
            key_count: prov.keypools.len(),
            healthy_keys: prov.keypools.len(),
        };

        let selected_trace_id = (self.drawer && self.page == PageId::Requests)
            .then(|| tel.traces.first().map(|t| t.request_id.clone()))
            .flatten();
        if self.drawer && self.page == PageId::Plugins {
            self.inspected_plugin_id = Some(s("middleware-redact"));
        }

        let preview_local_version = overview.status.version.clone();
        let preview_local_conn = InstanceConnectionState::from_safe_mode(overview.status.safe_mode);
        let live = LiveMatrix {
            tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: s("http://127.0.0.1:3625"),
            local_connection: preview_local_conn,
            local_version: Some(preview_local_version),
            remote_connection: InstanceConnectionState::Running,
            workspace_servers,
            remote_probe_testing: false,
            remote_probe_result: None,
            probing_servers: BTreeSet::new(),
            remote_connect_busy: false,
            remote_connect_result: None,
            rows,
            agents,
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            overview: Some(overview),
            keypools: prov.keypools,
            providers: prov.providers,
            provider_capabilities: prov.capabilities,
            provider_models: prov.provider_models,
            model_policy: ModelPolicyDto {
                global_max_context_tokens: Some(262_144),
                ..ModelPolicyDto::default()
            },
            web_search_policy: WebSearchPolicyDto {
                mode: WebSearchMode::Auto,
                per_provider: BTreeMap::new(),
            },
            detailed_models: prov.detailed_models,
            provider_models_refreshing: false,
            models_tab: usize::from(self.page == PageId::Routing),
            mcp_servers,
            reflected_tools,
            mcp_settings: json!({}),
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: serde_json::Value::Null,
            router_config,
            router_status: Some(zenpie_api::RouterStatus {
                plugin_id: Some(s("router-core")),
                ..zenpie_api::RouterStatus::default()
            }),
            provider_std_settings: serde_json::Value::Null,
            usage: super::usage_state::LiveUsageState::default(),
            peers,
            api_keys,
            admin_keys,
            zone_profiles,
            issued_key: None,
            logs: tel.logs,
            log_files: tel.log_files,
            selected_log_file: Some(s("zenpie-2026-12-11.jsonl")),
            log_tail_content: tel.log_tail,
            log_tail_loading: false,
            traces: tel.traces,
            selected_trace_id,
            network_config: NetworkConfigDto::default(),
            network_config_seq: 1,
            network_test_result: None,
            network_testing: false,
            provider_quotas: Some(tel.quotas),
            provider_quotas_fetched_at: Some(PREVIEW_NOW_SECS),
            provider_quotas_loading: false,
            sse_connected: true,
            usage_last_refreshed: Some(PREVIEW_NOW_SECS),
            pipeline,
            protocol,
            log_filter: 0,
            autostart: true,
            ota: Some(OtaSnapshot {
                prefs: UpdatePreferences::default(),
                state: UpdateState::UpToDate,
                topbar_hint: None,
                auto_disabled: false,
            }),
            local_plugins: Some(local_plugins),
            remote_catalog: Some(remote_catalog),
            catalog_syncing: false,
            batch_updating_plugins: false,
            updating_plugins: BTreeSet::new(),
            storage: Some(StorageStats {
                home_dir: s("~/.zenpie"),
                source_bytes: 3_420_000,
                cache_bytes: 18_900_000,
                logs_bytes: 2_150_000,
                state_bytes: 640_000,
            }),
            sync: Some(SyncStatus {
                enabled: true,
                git_available: true,
                git_version: Some(s("GitHub 私有仓库同步")),
                sync_plugin_id: Some(s("tools-git-sync")),
                sync_plugin_name: Some(s("GitHub 私有仓库同步")),
                config: SyncConfigDto {
                    remote_url: s("example/zenpie-sync"),
                    github_owner: s("example"),
                    github_repo: s("zenpie-sync"),
                    branch: s("main"),
                    has_git_token: true,
                    ..SyncConfigDto::default()
                },
                last_synced_commit: Some(s("a1b2c3d")),
                last_synced_at: Some(PREVIEW_NOW_SECS - 420),
                ..SyncStatus::default()
            }),
            generated_sync_key: None,
            prefs: DesktopPrefs {
                oobe_completed: true,
                ..DesktopPrefs::default()
            },
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: true,
            pending_focus_agent: None,
            mcp_enabled: true,
            skills_enabled: true,
            router_enabled: true,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: prov.status_views,
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            plugin_action_latest: BTreeMap::new(),
            plugin_action_running: BTreeMap::new(),
            mcp_curated_meta: crate::matrix::catalog::McpCuratedCatalogMeta::default(),
            mcp_curated_meta_plugin: None,
            skills_curated_meta: crate::matrix::skills_catalog::SkillsCuratedCatalogMeta::default(),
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
            agent_rows,
            global_rules: GlobalRulesSnapshot {
                path: PathBuf::from("~/.zenpie/config/AGENTS.md"),
                exists: true,
                bytes: 286,
                content: s(
                    "# 全局 AI 编程规则\n\n- 优先保持改动小而可验证\n- 不在代码与日志中写入密钥\n",
                ),
            },
            agent_pending_changes: BTreeMap::new(),
            status: Status::Ok,
            message: None,
        };

        self.capabilities = vec![
            crate::shell::CapabilityPlugin {
                plugin_id: s("preview-mcp"),
                slot: s("mcp"),
                label: s("MCPs"),
                layout: zenpie_decl::PageLayout::MasterDetail,
            },
            crate::shell::CapabilityPlugin {
                plugin_id: s("preview-skills"),
                slot: s("skills"),
                label: s("技能库"),
                layout: zenpie_decl::PageLayout::MasterDetail,
            },
        ];
        self.live = Some(live);
        self.rebuild_nav();
        self
    }
}
