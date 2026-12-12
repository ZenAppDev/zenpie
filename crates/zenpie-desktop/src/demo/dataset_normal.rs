use std::collections::BTreeMap;
use std::path::PathBuf;

use zenpie_agent::{FileChange, Preview};
use zenpie_api::{
    Assignment, LoadMode, McpConfigDto, McpServerAuthHeaderInfo, McpServerInfo, ModelPolicyDto,
    NetworkZone, PoolKeyStatus, ProtocolCapabilities, ProtocolConfig, ProtocolLossyMode,
    ProtocolPair, ProtocolStatus, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
    SearchConfigDto, SearchSourceDto, Status as GatewayStatus, Targets,
};

use super::DEMO_REFERENCE_NOW_MS;
use super::dataset_normal_providers::build_normal_agents_and_providers;
use super::dataset_normal_traces::build_normal_traces;
use super::eligibility::CapabilityEligibility;
use super::fixtures::build_demo_fixtures;
use super::types::{DemoDataset, DemoMode, DemoSkillMeta};
use crate::matrix::{Capability, MatrixRow};

// ------------------------------------------------------------------ Normal 数据集构造

pub(super) fn build_normal_dataset() -> DemoDataset {
    let now_ms = DEMO_REFERENCE_NOW_MS;
    let now_secs = now_ms / 1000;

    let bundle = build_normal_agents_and_providers(now_secs);

    let mcp_servers = vec![
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "context7".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.example.com/mcp".into(),
            auth_pool: Some("context7".into()),
            auth_headers: vec![McpServerAuthHeaderInfo {
                name: "authorization".into(),
                pool: "context7".into(),
                bearer: true,
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "default".into(),
                    masked: "ctx7••••8a1e".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            }],
            source: Some(serde_json::json!({"kind": "registry", "name": "context7"})),
        },
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "github".into(),
            label: "GitHub".into(),
            url: "https://api.githubcopilot.example.com/mcp/".into(),
            auth_pool: Some("github".into()),
            auth_headers: vec![McpServerAuthHeaderInfo {
                name: "authorization".into(),
                pool: "github".into(),
                bearer: true,
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "pat-read".into(),
                    masked: "ghp_••••4c9b".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            }],
            source: Some(serde_json::json!({"kind": "registry", "name": "github"})),
        },
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "postgres-ro".into(),
            label: "Postgres ReadOnly".into(),
            url: "http://127.0.0.1:8788/mcp".into(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(serde_json::json!({"kind": "manual"})),
        },
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "linear-docs".into(),
            label: "Linear".into(),
            url: "https://mcp.linear.example.com/sse".into(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(serde_json::json!({"kind": "manual"})),
        },
    ];

    let mcp_assignments = vec![
        Assignment {
            id: "context7".into(),
            label: "Context7".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec![
                    "opencode".into(),
                    "claude".into(),
                    "codex".into(),
                    "pi".into(),
                    "zed".into(),
                ],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "github".into(),
            label: "GitHub".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "postgres-ro".into(),
            label: "Postgres ReadOnly".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["claude".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "linear-docs".into(),
            label: "Linear".into(),
            enabled: false,
            targets: Targets::Specific { agents: Vec::new() },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "tool:tools-web-search::web_search".into(),
            label: "Web Search".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "tool:tools-web-search::fetch".into(),
            label: "Fetch".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec![
                    "opencode".into(),
                    "claude".into(),
                    "pi".into(),
                    "zed".into(),
                ],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "peer:hk-gpu".into(),
            label: "香港 GPU".into(),
            enabled: false,
            targets: Targets::Specific { agents: Vec::new() },
            load_mode: LoadMode::Dynamic,
        },
    ];

    let skills = vec![
        DemoSkillMeta {
            id: "rust-review".into(),
            name: "Rust 代码审查".into(),
            summary: "检查零 unsafe、错误处理与 crate 分层约束".into(),
            source_path: "~/.zenpie/data/skills/rust-review/SKILL.md".into(),
        },
        DemoSkillMeta {
            id: "verify-test".into(),
            name: "测试验证".into(),
            summary: "先建失败用例并在真实入口验证行为回归".into(),
            source_path: "~/.zenpie/data/skills/verify-test/SKILL.md".into(),
        },
        DemoSkillMeta {
            id: "docstrata".into(),
            name: "ADR 决策记录".into(),
            summary: "记录代码无法表达的架构取舍并校验 docs/ 目录".into(),
            source_path: "~/.zenpie/data/skills/docstrata/SKILL.md".into(),
        },
        DemoSkillMeta {
            id: "sql-tuning".into(),
            name: "SQL 查询调优".into(),
            summary: "未分配给任何 Agent 的新增技能示例".into(),
            source_path: "~/.zenpie/data/skills/sql-tuning/SKILL.md".into(),
        },
    ];

    let skill_assignments = vec![
        Assignment {
            id: "rust-review".into(),
            label: "Rust 代码审查".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "verify-test".into(),
            label: "测试验证".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "docstrata".into(),
            label: "ADR 决策记录".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "pi".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "sql-tuning".into(),
            label: "SQL 查询调优".into(),
            enabled: false,
            targets: Targets::Specific { agents: Vec::new() },
            load_mode: LoadMode::Static,
        },
    ];

    let mut matrix_rows = Vec::with_capacity(mcp_assignments.len() + skill_assignments.len());
    for a in &mcp_assignments {
        matrix_rows.push(MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: a.clone(),
        });
    }
    for a in &skill_assignments {
        matrix_rows.push(MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".into(),
            assignment: a.clone(),
        });
    }

    // 默认基线全部 5 个接管 Agent 处于已同步的平静健康状态（0 待写入）
    let pending_assignments = Vec::new();

    let mcp_config = McpConfigDto {
        enabled: true,
        servers: mcp_servers.clone(),
        assignments: mcp_assignments,
        search: SearchConfigDto {
            sources: vec![
                SearchSourceDto {
                    id: "anysearch".into(),
                    kind: "anysearch".into(),
                    pool: None,
                    enabled: true,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "tavily".into(),
                    kind: "tavily".into(),
                    pool: Some("tavily".into()),
                    enabled: true,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "exa".into(),
                    kind: "exa".into(),
                    pool: Some("exa".into()),
                    enabled: true,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "brave".into(),
                    kind: "brave".into(),
                    pool: Some("brave".into()),
                    enabled: false,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "searxng".into(),
                    kind: "searxng".into(),
                    base_url: Some("https://searx.example.com".into()),
                    pool: None,
                    enabled: false,
                },
            ],
        },
    };

    let mut previews = BTreeMap::new();
    previews.insert(
        "agent-claude".into(),
        Preview {
            agent: "agent-claude".into(),
            digest: "d1a4c9f8b2e3701564a9e8f1c0b2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0".into(),
            changes: vec![
                FileChange {
                    path: "~/.claude.json".into(),
                    real: PathBuf::from("/Users/demo/.claude.json"),
                    before: Some(
                        "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"zenpie\": {\n      \"type\": \"http\",\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }\n  }\n}\n"
                            .into(),
                    ),
                    after: Some(
                        "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"zenpie\": {\n      \"type\": \"http\",\n      \"url\": \"http://127.0.0.1:3625/mcp\",\n      \"headers\": {\n        \"x-zenpie-agent\": \"claude\"\n      }\n    }\n  }\n}\n"
                            .into(),
                    ),
                },
                FileChange {
                    path: "~/.claude/CLAUDE.md".into(),
                    real: PathBuf::from("/Users/demo/.claude/CLAUDE.md"),
                    before: Some(
                        "# Workspace Rules\n\n<!-- zenpie:begin owner=\"agent-claude\" -->\n- Use ZenPie MCP gateway for docs lookup.\n<!-- zenpie:end -->\n"
                            .into(),
                    ),
                    after: Some(
                        "# Workspace Rules\n\n<!-- zenpie:begin owner=\"agent-claude\" -->\n- Use ZenPie MCP gateway for docs lookup.\n- Read-only Postgres queries are available via `postgres-ro`.\n<!-- zenpie:end -->\n"
                            .into(),
                    ),
                },
                FileChange {
                    path: "~/.claude/skills/verify-test/SKILL.md".into(),
                    real: PathBuf::from("/Users/demo/.claude/skills/verify-test/SKILL.md"),
                    before: None,
                    after: Some(
                        "---\nname: verify-test\n---\n\n先编写可复现失败的测试用例，再在真实入口验证修复结果。\n"
                            .into(),
                    ),
                },
            ],
        },
    );
    previews.insert(
        "agent-opencode".into(),
        Preview {
            agent: "agent-opencode".into(),
            digest: "8f3b2c1d9e0a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c".into(),
            changes: vec![
                FileChange {
                    path: "~/.config/opencode/opencode.json".into(),
                    real: PathBuf::from("/Users/demo/.config/opencode/opencode.json"),
                    before: Some(
                        "{\n  \"model\": \"zenpie/claude-sonnet-4-6\",\n  \"mcp\": {\n    \"zenpie\": {\n      \"enabled\": false\n    }\n  }\n}\n"
                            .into(),
                    ),
                    after: Some(
                        "{\n  \"model\": \"zenpie/claude-sonnet-4-6\",\n  \"mcp\": {\n    \"zenpie\": {\n      \"enabled\": true,\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }\n  }\n}\n"
                            .into(),
                    ),
                },
                FileChange {
                    path: "~/.config/opencode/skills/verify-test/SKILL.md".into(),
                    real: PathBuf::from("/Users/demo/.config/opencode/skills/verify-test/SKILL.md"),
                    before: Some("---\nname: verify-test\n---\nOld managed skill.\n".into()),
                    after: None,
                },
            ],
        },
    );
    previews.insert(
        "agent-zed".into(),
        Preview {
            agent: "agent-zed".into(),
            digest: "5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d".into(),
            changes: vec![FileChange {
                path: "$CONFIG_DIR/zed/settings.json".into(),
                real: PathBuf::from("/Users/demo/.config/zed/settings.json"),
                before: Some(
                    "{\n  // 保留用户字体注释\n  \"buffer_font_size\": 13,\n  \"context_servers\": {}\n}\n"
                        .into(),
                ),
                after: Some(
                    "{\n  // 保留用户字体注释\n  \"buffer_font_size\": 13,\n  \"context_servers\": {\n    \"zenpie\": {\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }\n  }\n}\n"
                        .into(),
                ),
            }],
        },
    );

    let protocol_status = ProtocolStatus {
        active_plugin: Some("protocol-core".into()),
        generation: Some(3),
        capabilities: Some(ProtocolCapabilities {
            schema_version: 1,
            protocols: vec![
                "openai_chat".into(),
                "openai_responses".into(),
                "anthropic".into(),
                "gemini".into(),
            ],
            pairs: vec![
                ProtocolPair {
                    from: "openai_chat".into(),
                    to: "anthropic".into(),
                    streaming: true,
                },
                ProtocolPair {
                    from: "anthropic".into(),
                    to: "openai_chat".into(),
                    streaming: true,
                },
                ProtocolPair {
                    from: "openai_responses".into(),
                    to: "anthropic".into(),
                    streaming: true,
                },
            ],
            supports_strict: true,
        }),
        config: ProtocolConfig {
            lossy_mode: ProtocolLossyMode::BestEffort,
            expose_warning_header: true,
            max_instances: 32,
        },
        active_streams: 2,
        max_instances: 32,
        translations_ok: 1_842,
        translations_failed: 3,
    };

    let model_policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        per_agent_max_context_tokens: BTreeMap::from([
            ("claude".into(), 200_000),
            ("codex".into(), 400_000),
        ]),
        per_agent_reasoning_effort: BTreeMap::from([
            ("claude".into(), "high".into()),
            ("codex".into(), "high".into()),
            ("zed".into(), "medium".into()),
        ]),
    };

    let router_config = RouterConfigDto {
        routes: vec![
            RouterRouteDto {
                name: "claude-opus-4-6".into(),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        id: Some("zenmux-opus".into()),
                        description: Some("ZenMux Builder 优先".into()),
                        plugin: Some("provider-zenmux".into()),
                        provider: Some("zenmux-builder".into()),
                        pool: Some("zenmux-builder".into()),
                        model: "claude-opus-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                    RouterCandidateDto {
                        id: Some("anthropic-opus".into()),
                        description: Some("Anthropic 直连备用".into()),
                        plugin: Some("provider-std".into()),
                        provider: Some("anthropic".into()),
                        pool: Some("anthropic".into()),
                        model: "claude-opus-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                ],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "claude-sonnet-4-6".into(),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        id: Some("anthropic-sonnet".into()),
                        plugin: Some("provider-std".into()),
                        provider: Some("anthropic".into()),
                        pool: Some("anthropic".into()),
                        model: "claude-sonnet-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                    RouterCandidateDto {
                        id: Some("zenmux-sonnet".into()),
                        plugin: Some("provider-zenmux".into()),
                        provider: Some("zenmux-builder".into()),
                        pool: Some("zenmux-builder".into()),
                        model: "claude-sonnet-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                ],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "gpt-5.4".into(),
                strategy: "round_robin".into(),
                candidates: vec![RouterCandidateDto {
                    id: Some("openai-gpt54".into()),
                    plugin: Some("provider-std".into()),
                    provider: Some("openai".into()),
                    pool: Some("openai".into()),
                    model: "gpt-5.4".into(),
                    protocol: Some("openai_responses".into()),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "MiniMax-M5".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    id: Some("minimax-m5".into()),
                    plugin: Some("provider-minimax".into()),
                    provider: Some("minimax-cn".into()),
                    pool: Some("minimax-cn".into()),
                    model: "MiniMax-M5".into(),
                    protocol: Some("anthropic".into()),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "hk-gpu/deepseek-r1".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    id: Some("peer-hk-deepseek".into()),
                    description: Some("香港 GPU".into()),
                    target: Some("peer".into()),
                    peer_id: Some("hk-gpu".into()),
                    model: "deepseek-r1".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
        aliases: BTreeMap::from([("default".into(), "claude-sonnet-4-6".into())]),
        default_route: Some("claude-sonnet-4-6".into()),
    };

    let traces = build_normal_traces(now_ms);
    let fixtures = build_demo_fixtures(now_secs, false);

    DemoDataset {
        mode: DemoMode::Normal,
        now_ms,
        gateway_status: GatewayStatus {
            version: "0.4.5".into(),
            instance_id: "inst_local".into(),
            zone: NetworkZone::Local,
            federation_protocol_version: 1,
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 14_820,
            safe_mode: false,
            revision: 47,
            mcp_enabled: true,
            skills_enabled: true,
            web_search_mode: Default::default(),
        },
        agents: bundle.agents,
        providers: bundle.providers,
        provider_models: bundle.provider_models,
        keypools: bundle.keypools,
        key_meta: bundle.key_meta,
        provider_quotas: bundle.provider_quotas,
        mcp_servers,
        mcp_config,
        skills,
        matrix_rows,
        pending_assignments,
        previews,
        protocol_status,
        model_policy,
        router_config,
        traces,
        eligibility: CapabilityEligibility::default(),
        detailed_models: fixtures.detailed_models,
        provider_std_settings: fixtures.provider_std_settings,
        demo_mcp_registry: fixtures.demo_mcp_registry,
        demo_skills_search: fixtures.demo_skills_search,
        demo_sample_skill_review: fixtures.demo_sample_skill_review,
        local_plugins: fixtures.local_plugins,
        remote_catalog: fixtures.remote_catalog,
        sample_approval: fixtures.sample_approval,
        demo_plugin_ui: fixtures.demo_plugin_ui,
        peers: fixtures.peers,
        api_keys: fixtures.api_keys,
        admin_keys: fixtures.admin_keys,
        zone_profiles: fixtures.zone_profiles,
        log_files: fixtures.log_files,
        logs: fixtures.logs,
        storage: fixtures.storage,
        network_config: fixtures.network_config,
        sync_status: fixtures.sync_status,
        demo_sync_ssh_pubkey: fixtures.demo_sync_ssh_pubkey,
        demo_sync_snapshot_json: fixtures.demo_sync_snapshot_json,
        demo_drift_paths: fixtures.demo_drift_paths,
    }
}
