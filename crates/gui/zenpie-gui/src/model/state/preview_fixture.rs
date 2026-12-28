pub mod data;

use std::collections::BTreeMap;
use std::path::PathBuf;

use zenpie_api::{
    ADMIN_PROTOCOL_VERSION, BillingMode, ContextBreakdownDto, ContextItemDto, ContextPartDto,
    GatewayCapabilities, KeySummary, McpServerInfo, ModelPolicyDto, NetworkZone, PeerInfo,
    ReflectedToolInfo, RouterStatus, Status as GatewayStatus, StorageStats, SyncConfigDto,
    SyncStatus, TraceDetailDto, UsagePurpose, UsageStatusDto, UsageTraceSummaryDto, WebSearchMode,
    WebSearchPolicyDto, ZoneProfile,
};
use zenpie_decl::{Assignment, LoadMode, PageLayout, Targets};
use zenpie_x::json::json;
use zenpie_x::ota::{OtaStatus, ReleaseOffer, UpdateState};

use super::LiveMatrix;
use super::usage_state::LiveUsageState;
use crate::model::agent_labels::{AgentAuthDelivery, AgentCapabilities, AgentModelSupport};
use crate::model::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use crate::model::local_gateway::{
    LocalGatewayAvailability, LocalGatewayLocation, LocalGatewaySource,
};
use crate::model::matrix::{Capability, MatrixRow};
use crate::model::prefs::DesktopPrefs;
use crate::model::session::{
    InstanceConnectionState, LiveAgentRow, LiveOverview, OtaSnapshot, SessionClient,
    WorkspaceServerSummary,
};
use crate::model::shell::{CapabilityPlugin, PageId};
use crate::model::state::preview_fixture::data::{
    preview_plugins, preview_providers, preview_router_and_protocol, preview_telemetry, s, sv,
};
use crate::model::updater::UpdatePreferences;

pub fn preview_agents() -> (Vec<String>, Vec<LiveAgentRow>) {
    let rows = [
        (
            "agent-claude",
            "Claude Code",
            "1.0.24",
            true,
            Some("/usr/local/bin/claude"),
            Some("claude-sonnet-4"),
        ),
        (
            "agent-codex",
            "Codex",
            "0.42.0",
            true,
            Some("/usr/local/bin/codex"),
            Some("gpt-5.3-codex"),
        ),
        (
            "agent-opencode",
            "OpenCode",
            "0.9.8",
            true,
            Some("/usr/local/bin/opencode"),
            Some("mimo-v2-pro"),
        ),
        ("agent-zed", "Zed", "0.180.0", false, None, None),
    ]
    .into_iter()
    .map(|(pid, name, ver, detected, bin, model)| LiveAgentRow {
        plugin_id: s(pid),
        name: s(name),
        version: s(ver),
        active: true,
        detected,
        binary_path: bin.map(s),
        last_snapshot: detected.then(|| s("2026-12-11T08:10:00Z")),
        rules_support: AgentRulesSupport::default(),
        private_state: AgentPrivateState::default(),
        policy: AgentSyncPolicy {
            mode: AgentOwnershipMode::Merge,
            default_model: model.map(s),
            ..Default::default()
        },
        launch_status: None,
        capabilities: Default::default(),
    })
    .collect();
    (sv(&["claude", "codex", "opencode", "zed"]), rows)
}

pub fn preview_matrix_rows() -> (Vec<MatrixRow>, Vec<McpServerInfo>, Vec<ReflectedToolInfo>) {
    let rows = [
        (
            Capability::Mcp,
            "mcp-hub",
            "tool:tools-web-search::web_search",
            "Web Search",
            true,
            None,
        ),
        (
            Capability::Mcp,
            "mcp-hub",
            "tool:tools-media::generate_image",
            "Generate Image",
            true,
            Some(&["claude", "opencode"][..]),
        ),
        (
            Capability::Mcp,
            "mcp-hub",
            "context7",
            "Context7 文档库",
            true,
            Some(&["claude", "codex"][..]),
        ),
        (
            Capability::Mcp,
            "mcp-hub",
            "github",
            "GitHub 工具",
            true,
            Some(&["claude", "opencode"][..]),
        ),
        (
            Capability::Skills,
            "skills-hub",
            "rust-audit",
            "Rust 代码审计",
            true,
            None,
        ),
        (
            Capability::Skills,
            "skills-hub",
            "ui-review",
            "界面视觉走查",
            true,
            Some(&["claude", "codex"][..]),
        ),
        (
            Capability::Skills,
            "skills-hub",
            "git-release",
            "发布检查清单",
            false,
            Some(&["codex"][..]),
        ),
    ]
    .into_iter()
    .map(|(capability, pid, id, label, enabled, agents)| MatrixRow {
        capability,
        plugin_id: s(pid),
        assignment: Assignment {
            id: s(id),
            label: s(label),
            enabled,
            load_mode: LoadMode::Static,
            targets: agents.map_or(Targets::Global, |list| Targets::Specific {
                agents: sv(list),
            }),
        },
    })
    .collect();
    let mcp_servers = [
        (
            "context7",
            "Context7 文档库",
            "https://mcp.context7.com/mcp",
            None,
            "registry",
        ),
        (
            "github",
            "GitHub 工具",
            "https://api.githubcopilot.com/mcp",
            Some("github"),
            "manual",
        ),
    ]
    .into_iter()
    .map(|(id, label, url, pool, kind)| McpServerInfo {
        plugin_id: s("mcp-hub"),
        id: s(id),
        label: s(label),
        url: s(url),
        command: None,
        args: vec![],
        env: vec![],
        auth_pool: pool.map(s),
        auth_headers: vec![],
        source: Some(json!({ "kind": kind })),
        canonical_slug: Some(s(id)),
        oauth: None,
    })
    .collect();
    let reflected_tools = [
        (
            "tool:tools-web-search::web_search",
            "tools-web-search",
            "联网搜索",
            "web_search",
            "Web Search",
            "通过已配置的搜索源插件执行联网检索",
            "search",
            json!({ "readOnlyHint": true, "openWorldHint": true }),
        ),
        (
            "tool:tools-media::generate_image",
            "tools-media",
            "媒体生成",
            "generate_image",
            "Generate Image",
            "经由已启用的图像生成模型供应商插件生成图片",
            "media",
            json!({ "openWorldHint": true }),
        ),
    ]
    .into_iter()
    .map(
        |(tid, pid, pname, name, title, desc, cat, ann)| ReflectedToolInfo {
            tool_id: s(tid),
            plugin_id: s(pid),
            plugin_name: s(pname),
            name: s(name),
            title: Some(s(title)),
            description: s(desc),
            category: Some(s(cat)),
            input_schema: None,
            annotations: Some(ann),
            ..Default::default()
        },
    )
    .collect();
    (rows, mcp_servers, reflected_tools)
}

pub fn preview_live_matrix(page: &PageId, drawer: bool) -> (LiveMatrix, Vec<CapabilityPlugin>) {
    let tx = SessionClient::disconnected();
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
                ..Default::default()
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
    let ver = env!("CARGO_PKG_VERSION");
    let now_secs = zenpie_x::now_unix_secs();
    let capabilities_dto = GatewayCapabilities {
        protocol_version: ADMIN_PROTOCOL_VERSION,
        gateway_os: std::env::consts::OS.into(),
        gateway_arch: std::env::consts::ARCH.into(),
        host_local_fs: true,
        ota_supported: true,
        sync_supported: true,
        plugins_supported: true,
    };
    let status = GatewayStatus {
        version: s(ver),
        instance_id: s("inst_local_preview"),
        zone: NetworkZone::Local,
        capabilities: capabilities_dto.clone(),
        inference_addr: s("127.0.0.1:3625"),
        admin_addr: s("127.0.0.1:3626"),
        uptime_secs: 7_420,
        mcp_enabled: true,
        router_enabled: true,
        ..Default::default()
    };
    let local_conn = InstanceConnectionState::from_safe_mode(status.safe_mode);
    let selected_trace_id = (drawer && *page == PageId::Requests)
        .then(|| tel.traces.first().map(|t| t.request_id.clone()))
        .flatten();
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
                        items: vec![],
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
                        items: vec![],
                    },
                    ContextPartDto {
                        kind: s("memory"),
                        tokens: 270,
                        items: vec![],
                    },
                ],
            }),
            has_preview: true,
            ..Default::default()
        }),
    });
    let rel = "https://github.com/ZenAppDev/zenpie/releases";
    let ota_offer = ReleaseOffer {
        version: s("0.3.0"),
        tag: s("v0.3.0"),
        asset_name: s("zenpie-v0.3.0-windows-x86_64.zip"),
        download_url: format!("{rel}/download/v0.3.0/zenpie-v0.3.0-windows-x86_64.zip"),
        checksum_url: format!("{rel}/download/v0.3.0/zenpie-v0.3.0-windows-x86_64.zip.sha256"),
        notes_url: Some(format!("{rel}/tag/v0.3.0")),
        release_notes: Some(s(
            "### Added\n- Google 风格视觉改版与小窗口交互\n- 用量用途多维归因与趋势图表\n- 插件自动更新与后台校验状态",
        )),
        is_zip: true,
        is_prerelease: false,
    };
    let pool_len = prov.keypools.len();
    let live = LiveMatrix {
        local_gateway: LocalGatewayAvailability::Available(LocalGatewayLocation {
            path: PathBuf::from("~/.zenpie/bin/zenpie"),
            source: LocalGatewaySource::HomeBin,
        }),
        gateway_capabilities: capabilities_dto,
        local_connection: local_conn,
        local_version: Some(s(ver)),
        workspace_servers: vec![WorkspaceServerSummary {
            id: s("corp-gpu"),
            name: s("内网算力节点"),
            zone: NetworkZone::Intranet,
            env: Some(s("prod")),
            inference_url: s("http://10.20.0.18:3625"),
            admin_url: Some(s("http://10.20.0.18:3626")),
            manageable: true,
            online: Some(true),
            latency_ms: Some(14),
            version: Some(s(ver)),
            last_error: None,
        }],
        rows,
        agents,
        overview: Some(LiveOverview {
            status,
            agent_count: 3,
            pool_count: pool_len,
            key_count: pool_len,
            healthy_keys: pool_len,
        }),
        keypools: prov.keypools,
        providers: prov.providers,
        provider_capabilities: prov.capabilities,
        provider_models: prov.provider_models,
        model_policy: ModelPolicyDto {
            global_max_context_tokens: Some(262_144),
            ..Default::default()
        },
        web_search_policy: WebSearchPolicyDto {
            mode: WebSearchMode::Auto,
            per_provider: BTreeMap::new(),
        },
        detailed_models: prov.detailed_models,
        models_tab: usize::from(*page == PageId::Routing),
        mcp_servers,
        reflected_tools,
        mcp_settings: json!({}),
        router_config,
        router_status: Some(RouterStatus {
            plugin_id: Some(s("router-core")),
            ..Default::default()
        }),
        peers: vec![PeerInfo {
            id: s("corp-gpu"),
            name: s("内网算力节点"),
            instance_id: Some(s("inst_corp_gpu_01")),
            zone: NetworkZone::Intranet,
            env: Some(s("prod")),
            inference_url: s("http://10.20.0.18:3625"),
            admin_url: Some(s("http://10.20.0.18:3626")),
            ..Default::default()
        }],
        api_keys: vec![
            KeySummary {
                id: s("key_claude_local"),
                label: s("Claude Code 本地调用"),
                agent: Some(s("claude")),
                allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
                ..Default::default()
            },
            KeySummary {
                id: s("key_codex_local"),
                label: s("Codex CLI 本地调用"),
                agent: Some(s("codex")),
                allowed_zones: vec![NetworkZone::Local],
                ..Default::default()
            },
        ],
        admin_keys: vec![KeySummary {
            id: s("adm_desktop"),
            label: s("桌面客户端主控密钥"),
            ..Default::default()
        }],
        zone_profiles: vec![ZoneProfile {
            id: s("corp-intranet"),
            label: s("公司仓库 · 仅内网"),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
            allowed_envs: sv(&["prod"]),
        }],
        logs: tel.logs,
        gateway_log_files: tel.log_files,
        gui_log_files: Vec::new(),
        selected_log_file: Some(s("zenpie-2026-12-11.jsonl")),
        log_tail_content: tel.log_tail,
        traces: tel.traces,
        selected_trace_id: selected_trace_id.clone(),
        usage: LiveUsageState {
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
            detail_request_id: selected_trace_id,
            detail: preview_detail,
            ..Default::default()
        },
        network_config_seq: 1,
        provider_quotas: Some(tel.quotas),
        provider_quotas_fetched_at: Some(now_secs),
        sse_connected: true,
        usage_last_refreshed: Some(now_secs),
        pipeline,
        protocol,
        autostart: true,
        gui_ota: Some(OtaSnapshot {
            prefs: UpdatePreferences::default(),
            state: UpdateState::Available(ota_offer.clone()),
            status: OtaStatus::default(),
            topbar_hint: Some(s("客户端可更新 v0.3.0")),
            auto_disabled: false,
        }),
        gateway_ota: Some(OtaSnapshot {
            prefs: UpdatePreferences::default(),
            state: UpdateState::Available(ota_offer),
            status: OtaStatus::default(),
            topbar_hint: Some(s("服务可更新 v0.3.0")),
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
                ..Default::default()
            },
            last_synced_commit: Some(s("a1b2c3d")),
            last_synced_at: Some(now_secs - 420),
            ..Default::default()
        }),
        prefs: DesktopPrefs {
            oobe_completed: true,
            ..Default::default()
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
    let capabilities = vec![
        CapabilityPlugin {
            plugin_id: s("preview-mcp"),
            slot: s("mcp"),
            label: s("MCPs"),
            layout: PageLayout::MasterDetail,
        },
        CapabilityPlugin {
            plugin_id: s("preview-skills"),
            slot: s("skills"),
            label: s("技能库"),
            layout: PageLayout::MasterDetail,
        },
    ];
    (live, capabilities)
}
