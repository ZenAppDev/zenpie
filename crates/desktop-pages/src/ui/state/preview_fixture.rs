pub use desktop_widgets::ui::state::preview_fixture::*;

use super::{LiveMatrix, ShellView};
use crate::agent_labels::{AgentAuthDelivery, AgentCapabilities, AgentModelSupport};
use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::session::{
    InstanceConnectionState, LiveAgentRow, LiveOverview, OtaSnapshot, WorkspaceServerSummary,
};
use crate::shell::PageId;
use crate::updater::UpdatePreferences;
use desktop_widgets::ui::state::preview_fixture::data::{
    preview_plugins, preview_providers, preview_router_and_protocol, preview_telemetry, s, sv,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_api::{
    BillingMode, ContextBreakdownDto, ContextItemDto, ContextPartDto, KeySummary, ModelPolicyDto,
    NetworkZone, PeerInfo, Status as GatewayStatus, StorageStats, SyncConfigDto, SyncStatus,
    TraceDetailDto, UsagePurpose, UsageStatusDto, UsageTraceSummaryDto, WebSearchMode,
    WebSearchPolicyDto, ZoneProfile,
};
use zenpie_x::ota::{OtaStatus, ReleaseOffer, UpdateState};

impl ShellView {
    pub fn with_preview_live(mut self) -> Self {
        let (tx, _rx) = unbounded_channel();
        let (mut agents, mut agent_rows) = preview_agents();
        agents.insert(0, s("agy"));
        agent_rows.insert(
            0,
            LiveAgentRow {
                plugin_id: s("agent-agy"),
                name: s("Antigravity CLI"),
                version: s("0.0.6"),
                active: true,
                detected: true,
                binary_path: Some(s("/usr/local/bin/agy")),
                last_snapshot: Some(s("2026-12-11T08:12:00Z")),
                rules_support: AgentRulesSupport {
                    global_path: Some(s("~/.gemini/config/GEMINI.md")),
                    workspace_path: None,
                },
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy {
                    mode: AgentOwnershipMode::Merge,
                    sync_models: false,
                    sync_mcp: true,
                    sync_skills: true,
                    sync_rules: true,
                    ..AgentSyncPolicy::default()
                },
                launch_status: None,
                capabilities: AgentCapabilities {
                    model_support: AgentModelSupport::None,
                    supports_mcp: true,
                    supports_reasoning_effort: false,
                    progressive_skills: true,
                    rules_paths: sv(&["~/.gemini/config/GEMINI.md"]),
                    skills_dir: Some(s("~/.gemini/skills")),
                    launch: None,
                    auth_delivery: Some(AgentAuthDelivery {
                        kind: s("none"),
                        agent_key_id: String::new(),
                        notice: s("Antigravity CLI 由内置登录态管理模型，ZenPie 仅同步 MCPs、技能库与 GEMINI.md 规则。"),
                    }),
                },
            },
        );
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
        let preview_now_secs = zenpie_x::now_unix_secs();
        let preview_local_conn = InstanceConnectionState::from_safe_mode(overview.status.safe_mode);
        let preview_detail = selected_trace_id.as_ref().map(|req_id| TraceDetailDto {
            available: true,
            reason: None,
            plugin_id: Some(s("observer-usage")),
            found: true,
            has_preview: true,
            trace: Some(UsageTraceSummaryDto {
                request_id: req_id.clone(),
                kind: s("inference"),
                purpose: UsagePurpose::ToolUse,
                billing_mode: BillingMode::Payg,
                agent: Some(s("claude")),
                route_name: Some(s("coding")),
                route_kind: Some(s("failover")),
                model: Some(s("claude-sonnet-4")),
                actual_model: Some(s("claude-sonnet-4")),
                served_model: Some(s("claude-sonnet-4")),
                provider: Some(s("anthropic")),
                status: 200,
                total_ms: 840,
                ttft_ms: Some(210),
                first_text_ms: Some(245),
                generation_ms: Some(595),
                input_tokens: Some(4_210),
                output_tokens: Some(680),
                cache_read_tokens: Some(3_020),
                cache_write_tokens: Some(420),
                cache_write_1h_tokens: Some(180),
                asked_effort: Some(s("high")),
                reasoning_effort: Some(s("medium")),
                billed_cost_usd: 0.0184,
                list_cost_usd: 0.0292,
                cache_saved_usd: 0.0108,
                estimated_cost_usd: 0.0184,
                context_breakdown: Some(ContextBreakdownDto {
                    tokens: 4_210,
                    counted: true,
                    held: false,
                    turns: 4,
                    parts: vec![
                        ContextPartDto {
                            kind: s("chat"),
                            tokens: 2_120,
                            items: Vec::new(),
                        },
                        ContextPartDto {
                            kind: s("tools"),
                            tokens: 1_140,
                            items: vec![ContextItemDto {
                                name: s("read_file"),
                                tag: s("mcp"),
                                n: 3,
                                tokens: 1_140,
                            }],
                        },
                        ContextPartDto {
                            kind: s("system"),
                            tokens: 680,
                            items: Vec::new(),
                        },
                        ContextPartDto {
                            kind: s("memory"),
                            tokens: 270,
                            items: Vec::new(),
                        },
                    ],
                }),
                has_preview: true,
                ..UsageTraceSummaryDto::default()
            }),
        });
        let usage_state = crate::ui::state::usage_state::LiveUsageState {
            status: Some(UsageStatusDto {
                available: true,
                reason: None,
                plugin_id: Some(s("observer-usage")),
                label: Some(s("用量记录与上下文分析")),
                source: Some(s("observer-usage")),
                schema_version: 2,
                capabilities: sv(&["summary_v2", "timeseries", "purpose_attribution"]),
                capture_prompt_preview: true,
            }),
            summary: Some(tel.usage_summary),
            budget: Some(tel.budget),
            detail_request_id: selected_trace_id.clone(),
            detail: preview_detail,
            ..Default::default()
        };
        let ota_offer = ReleaseOffer {
            version: s("0.3.0"),
            tag: s("v0.3.0"),
            asset_name: s("zenpie-v0.3.0-windows-x86_64.zip"),
            download_url: s(
                "https://github.com/ZenAppDev/zenpie/releases/download/v0.3.0/zenpie-v0.3.0-windows-x86_64.zip",
            ),
            checksum_url: s(
                "https://github.com/ZenAppDev/zenpie/releases/download/v0.3.0/zenpie-v0.3.0-windows-x86_64.zip.sha256",
            ),
            notes_url: Some(s("https://github.com/ZenAppDev/zenpie/releases/tag/v0.3.0")),
            release_notes: Some(s(
                "### Added\n- Google 风格视觉改版与小窗口交互\n- 用量用途多维归因与趋势图表\n- 插件自动更新与后台校验状态",
            )),
            is_zip: true,
            is_prerelease: false,
        };
        let live = LiveMatrix {
            local_connection: preview_local_conn,
            local_version: Some(preview_local_version),
            workspace_servers,
            rows,
            agents,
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
            models_tab: usize::from(self.page == PageId::Routing),
            mcp_servers,
            reflected_tools,
            mcp_settings: json!({}),
            router_config,
            router_status: Some(zenpie_api::RouterStatus {
                plugin_id: Some(s("router-core")),
                ..zenpie_api::RouterStatus::default()
            }),
            peers,
            api_keys,
            admin_keys,
            zone_profiles,
            logs: tel.logs,
            log_files: tel.log_files,
            selected_log_file: Some(s("zenpie-2026-12-11.jsonl")),
            log_tail_content: tel.log_tail,
            traces: tel.traces,
            selected_trace_id,
            usage: usage_state,
            network_config_seq: 1,
            provider_quotas: Some(tel.quotas),
            provider_quotas_fetched_at: Some(preview_now_secs),
            sse_connected: true,
            usage_last_refreshed: Some(preview_now_secs),
            pipeline,
            protocol,
            autostart: true,
            ota: Some(OtaSnapshot {
                prefs: UpdatePreferences::default(),
                state: UpdateState::Available(ota_offer),
                status: OtaStatus::default(),
                topbar_hint: Some(s("更新可用 v0.3.0")),
                auto_disabled: false,
            }),
            local_plugins: Some(local_plugins),
            remote_catalog: Some(remote_catalog),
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
                last_synced_at: Some(preview_now_secs - 420),
                ..SyncStatus::default()
            }),
            prefs: DesktopPrefs {
                oobe_completed: true,
                ..DesktopPrefs::default()
            },
            snapshot_loaded: true,
            skills_enabled: true,
            plugin_status_views: prov.status_views,
            agent_rows,
            global_rules: GlobalRulesSnapshot {
                path: PathBuf::from("~/.zenpie/config/AGENTS.md"),
                exists: true,
                bytes: 286,
                content: s(
                    "# 全局 AI 编程规则\n\n- 优先保持改动小而可验证\n- 不在代码与日志中写入密钥\n",
                ),
            },
            ..LiveMatrix::base(tx)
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
