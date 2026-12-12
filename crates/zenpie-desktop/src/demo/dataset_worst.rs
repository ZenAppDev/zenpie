use std::collections::BTreeMap;
use std::path::PathBuf;

use zenpie_agent::{FileChange, Preview};
use zenpie_api::{
    Assignment, LoadMode, McpConfigDto, McpServerInfo, ModelPolicyDto, NetworkZone, PoolKeyStatus,
    PoolStatus, ProtocolConfig, ProtocolStatus, ProviderCapabilityInfo, ProviderModelFetchStatus,
    ProviderModelItem, ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse,
    ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus,
    ProviderQuotaWindow, RequestTrace, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
    SearchConfigDto, Status as GatewayStatus, Targets, TraceHop,
};

use super::DEMO_REFERENCE_NOW_MS;
use super::eligibility::CapabilityEligibility;
use super::fixtures::build_demo_fixtures;
use super::types::{
    DemoAgent, DemoDataset, DemoKeyMeta, DemoMode, DemoSkillMeta, PendingAssignmentChange,
    PendingChangeKind,
};
use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy,
};
use crate::matrix::{Capability, MatrixRow};

// ------------------------------------------------------------------ WorstCase 数据集构造（break-ui）

/// 超过 120 字符的真实企业级模型 ID（测试单行截断、中间省略与路由列宽）。
pub const WORST_CASE_LONG_MODEL_ID: &str = "enterprise-gateway-eu-central-1/anthropic.claude-opus-4-6-20260901-v2:0-extended-thinking-context-1m-dedicated-provisioned-throughput";

/// 无空格不可断行的长 MCP Streamable HTTP 端点 URL（使用 RFC 2606 `.example.com` 保留域名）。
pub const WORST_CASE_UNBREAKABLE_MCP_URL: &str = "https://mcp.northwind-industries-holdings.example.com/workspaces/platform-infrastructure/v2/streamable-http/9f8e7d6c5b4a4c3d8e2f1a0b9c8d7e6f?transport=sse&tenant=global-enterprise-prod";

pub(super) fn build_worst_case_dataset() -> DemoDataset {
    let now_ms = DEMO_REFERENCE_NOW_MS;
    let now_secs = now_ms / 1000;

    // 覆盖 CATALOG.md 中的 CJK+English+emoji、越南语堆叠变音符、单字母名、德语超长复合词、HTML 转义字面量与缺失可选字段
    let agents = vec![
        DemoAgent {
            agent_id: "opencode".into(),
            plugin_id: "agent-opencode".into(),
            name: "🦊 OpenCode · 生产工作区 Aleksandra Wiśniewska-Kowalczyk".into(),
            version: "0.4.5-rc.12+20261209.abcdef123456".into(),
            active: true,
            last_snapshot: Some("snap-opencode-9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f".into()),
            rules_support: AgentRulesSupport {
                global_path: Some(
                    "~/.config/opencode/workspaces/northwind-industries-holdings/AGENTS.md".into(),
                ),
                workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: vec![
                    "Benachrichtigungseinstellungen-MCP-Gateway".into(),
                    "<script>alert(1)</script> &amp; **bold**".into(),
                ],
                private_skill_names: vec!["Q3-Board-Deck-FINAL-v12-approved-by-legal".into()],
                managed_skill_names: (1..=12).map(|i| format!("skill-managed-{i:03}")).collect(),
                skills_dir: Some("~/.config/opencode/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
                reasoning_effort: Some("xhigh".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.config/opencode/opencode.json".into()),
            pending_sync: true,
        },
        DemoAgent {
            agent_id: "claude".into(),
            plugin_id: "agent-claude".into(),
            name: "👩🏽‍💻 Claude Code (Đặng Thị Ngọc Hân · 企业研发集群)".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: None, // 缺失可选字段
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::FullTakeover,
                default_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: None,
            pending_sync: true,
        },
        DemoAgent {
            agent_id: "codex".into(),
            plugin_id: "agent-codex".into(),
            name: "J".into(), // 单字母极端短名
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("s1".into()),
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("m".into()),
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.codex/config.toml".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "pi".into(),
            plugin_id: "agent-pi".into(),
            name: "王秀英 · Christopher Alexander Montgomery III".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: None, // 跟随网关默认（缺失自身覆盖）
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: None,
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "zed".into(),
            plugin_id: "agent-zed".into(),
            name: "Zed · Benachrichtigungseinstellungen".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                sync_skills: false,
                default_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: Some("$CONFIG_DIR/zed/settings.json".into()),
            pending_sync: true,
        },
        DemoAgent {
            agent_id: "dsh".into(),
            plugin_id: "agent-dsh".into(),
            name: "<script>alert(1)</script> &amp; **bold**".into(),
            version: "0.4.5".into(),
            active: false,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Private,
                sync_models: false,
                sync_mcp: false,
                sync_skills: false,
                sync_rules: false,
                default_model: None,
                backup_model: None,
                reasoning_effort: None,
            },
            config_path: None,
            pending_sync: false,
        },
    ];

    // 密钥池覆盖：空池（0 把 Key）、单把 Key 池、多状态高密度池（16 把 Key）
    let mut dense_keys = Vec::with_capacity(16);
    let mut key_meta = BTreeMap::new();
    for i in 1..=16u64 {
        let (health, cooldown, disabled, err) = match i {
            1 => ("healthy", None, false, None),
            2..=4 => (
                "cooldown",
                Some(3_600 * i),
                false,
                Some(format!(
                    "HTTP 429 rate_limit_exceeded on bartholomew.fitzgerald@northwind-industries-holdings.example.com (retry_after={}s)",
                    3_600 * i
                )),
            ),
            5..=7 => (
                "invalid",
                None,
                true,
                Some("凭据已吊销（401 Unauthorized）".into()),
            ),
            8 => (
                "half_open",
                Some(12),
                false,
                Some("正在尝试恢复连接".into()),
            ),
            _ => ("healthy", None, false, None),
        };
        dense_keys.push(PoolKeyStatus {
            id: i,
            label: if i == 1 {
                "主密钥 · 生产集群 northwind-industries-holdings-eu-central-1".into()
            } else {
                format!("key-{i:02}")
            },
            masked: format!("sk-x••••{i:04x}"),
            health: health.into(),
            cooldown_secs: cooldown,
            weight: if i == 1 { 100 } else { 1 },
            priority: (i - 1) as u32,
        });
        key_meta.insert(
            ("provider-enterprise".into(), "enterprise-primary".into(), i),
            DemoKeyMeta {
                disabled,
                requests: if i == 1 { 9_999_999 } else { 0 },
                latency_ms: if i == 1 { Some(99_999) } else { None },
                last_error: err,
                is_primary_active: i == 1,
            },
        );
    }

    let keypools = vec![
        PoolStatus {
            plugin: "provider-enterprise".into(),
            pool: "enterprise-primary".into(),
            strategy: "failover".into(),
            keys: dense_keys,
        },
        // 1-item edge
        PoolStatus {
            plugin: "provider-single".into(),
            pool: "single-key-pool".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "1".into(),
                masked: "••••".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        },
        // 0-item empty pool edge
        PoolStatus {
            plugin: "provider-empty".into(),
            pool: "unconfigured-empty-pool".into(),
            strategy: "failover".into(),
            keys: Vec::new(),
        },
    ];
    key_meta.insert(
        ("provider-single".into(), "single-key-pool".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 1,
            latency_ms: Some(0),
            last_error: None,
            is_primary_active: true,
        },
    );

    let providers = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-enterprise".into(),
            plugin_name: "Northwind Enterprise Gateway & Multi-Region Inference Router".into(),
            provider_id: "enterprise-primary".into(),
            name: "Northwind Enterprise Gateway · 欧洲中部主集群".into(),
            auth: vec!["api_key".into(), "oauth".into()],
            quota_supported: Some(true),
            protocols: vec!["anthropic".into(), "openai_chat".into(), "gemini".into()],
            default_base_url: Some(WORST_CASE_UNBREAKABLE_MCP_URL.into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-single".into(),
            plugin_name: "S".into(),
            provider_id: "single-key-pool".into(),
            name: "S".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-empty".into(),
            plugin_name: "Empty Provider".into(),
            provider_id: "unconfigured-empty-pool".into(),
            name: "未配置空池供应商".into(),
            auth: Vec::new(),
            quota_supported: None,
            protocols: Vec::new(),
            ..ProviderCapabilityInfo::default()
        },
    ];

    let provider_models = ProviderModelsResponse {
        ttl_secs: 0,
        updated_at: 0, // 零时间戳边界
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-enterprise".into(),
                provider_id: "enterprise-primary".into(),
                label: "Northwind Enterprise Gateway · 欧洲中部主集群".into(),
                pool: "enterprise-primary".into(),
                protocols: vec!["anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: WORST_CASE_LONG_MODEL_ID.into(),
                    name: WORST_CASE_LONG_MODEL_ID.into(),
                    owned_by: None,
                    protocols: vec!["anthropic".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(10_000_000),
                        output: None,
                    }),
                    enabled: true,
                    reasoning_efforts: vec![
                        "off".into(),
                        "minimal".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                        "max".into(),
                    ],
                    default_reasoning_effort: None,
                    ..ProviderModelItem::default()
                }],
                fetched_at: now_secs,
                enabled_count: 1,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-empty".into(),
                provider_id: "unconfigured-empty-pool".into(),
                label: "未配置空池供应商".into(),
                pool: "unconfigured-empty-pool".into(),
                status: ProviderModelFetchStatus::Error,
                models: Vec::new(),
                stale: true,
                error: Some(
                    "上游返回 503 Service Unavailable：https://api.northwind-industries-holdings.example.com/v1/models 连接超时（30000ms）"
                        .into(),
                ),
                latency_ms: 30_000,
                enabled_count: 0,
                ..ProviderModelsEntry::default()
            },
        ],
        routes_added: Vec::new(),
    };

    // 配额极值：0% 剩余（usage 100%）、100% 剩余（usage 0%）、超限 142%、负余额 -$12,345,678.90、未配置空快照
    let provider_quotas = ProviderQuotaResponse {
        fetched_at: now_secs,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-enterprise".into(),
                provider_id: "enterprise-primary".into(),
                label: "Northwind Enterprise · 0% 剩余与超限".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("enterprise-tier".into()),
                    label: None,
                    unit: Some("Tokens".into()),
                    healthy: Some(false),
                    warning: Some("当前周期配额已耗尽（0% 剩余）并产生超额透支".into()),
                    currency: Some("usd".into()),
                    balance: Some(-12_345_678.90),
                    display: Some("-$12,345,678.90".into()),
                    windows: vec![
                        ProviderQuotaWindow {
                            name: "5 小时（已耗尽 0% 剩余）".into(),
                            used: Some(1_000_000.0),
                            limit: Some(1_000_000.0),
                            usage_percent: Some(100.0),
                            ..ProviderQuotaWindow::default()
                        },
                        ProviderQuotaWindow {
                            name: "本月（超限 142%）".into(),
                            used: Some(14_200_000.0),
                            limit: Some(10_000_000.0),
                            usage_percent: Some(142.0),
                            ..ProviderQuotaWindow::default()
                        },
                    ],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 9_999,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-single".into(),
                provider_id: "single-key-pool".into(),
                label: "S · 100% 满额剩余".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("full".into()),
                    unit: Some("Flows".into()),
                    healthy: Some(true),
                    windows: vec![ProviderQuotaWindow {
                        name: "5 小时（100% 剩余）".into(),
                        used: Some(0.0),
                        limit: Some(1_000_000.0),
                        usage_percent: Some(0.0),
                        ..ProviderQuotaWindow::default()
                    }],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 0,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-empty".into(),
                provider_id: "unconfigured-empty-pool".into(),
                label: "未配置空池供应商".into(),
                status: ProviderQuotaStatus::Unconfigured,
                quota: None,
                message: None,
                latency_ms: 0,
                ..ProviderQuotaEntry::default()
            },
        ],
    };

    // 200+ 列表条目：120 个 MCP Server + 2 个内置搜索工具 + 90 个 Skills = 212 条
    let mut mcp_servers = Vec::with_capacity(120);
    let mut mcp_assignments = Vec::with_capacity(122);
    for i in 0..120usize {
        let id = if i == 0 {
            "northwind-unbreakable-streamable-http-enterprise-gateway".to_string()
        } else if i == 1 {
            "j".to_string()
        } else {
            format!("mcp-service-{i:03}")
        };
        let label = match i {
            0 => "🦊 Northwind MCP · Aleksandra Wiśniewska-Kowalczyk (生产只读集群)".into(),
            1 => "J".into(),
            2 => "Benachrichtigungseinstellungen-MCP-Server".into(),
            3 => "<script>alert(1)</script> &amp; **bold**".into(),
            4 => "Paramètres de confidentialité et de sécurité · 能力网关".into(),
            _ => format!("企业服务节点 #{i:03} · analytics-pipeline-v2"),
        };
        let url = if i == 0 {
            WORST_CASE_UNBREAKABLE_MCP_URL.to_string()
        } else {
            format!(
                "https://mcp-{i:03}.northwind-industries-holdings.example.com/v2/streamable/9f8e7d6c5b4a{i:04}"
            )
        };
        mcp_servers.push(McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: id.clone(),
            label: label.clone(),
            url,
            auth_pool: None,
            auth_headers: Vec::new(),
            source: None,
        });
        let (enabled, targets) = match i % 4 {
            0 => (
                true,
                Targets::Specific {
                    agents: vec!["opencode".into(), "claude".into(), "zed".into()],
                },
            ),
            1 => (
                true,
                Targets::Specific {
                    agents: vec!["codex".into()],
                },
            ),
            2 => (true, Targets::Global),
            _ => (false, Targets::Specific { agents: Vec::new() }),
        };
        mcp_assignments.push(Assignment {
            id,
            label,
            enabled,
            targets,
            load_mode: if i % 2 == 0 {
                LoadMode::Static
            } else {
                LoadMode::Dynamic
            },
        });
    }
    mcp_assignments.push(Assignment {
        id: "tool:tools-web-search::web_search".into(),
        label: "Web Search".into(),
        enabled: true,
        targets: Targets::Specific {
            agents: vec!["opencode".into(), "claude".into()],
        },
        load_mode: LoadMode::Dynamic,
    });
    mcp_assignments.push(Assignment {
        id: "tool:tools-web-search::fetch".into(),
        label: "Fetch".into(),
        enabled: false,
        targets: Targets::Specific { agents: Vec::new() },
        load_mode: LoadMode::Static,
    });
    mcp_assignments.push(Assignment {
        id: "tool:tools-media::generate_image".into(),
        label: "Generate Image".into(),
        enabled: true,
        targets: Targets::Specific {
            agents: vec!["opencode".into()],
        },
        load_mode: LoadMode::Dynamic,
    });
    mcp_assignments.push(Assignment {
        id: "tool:tools-legacy::old_action".into(),
        label: "Legacy Action（插件未启用）".into(),
        enabled: true,
        targets: Targets::Specific {
            agents: vec!["claude".into()],
        },
        load_mode: LoadMode::Static,
    });

    let mut skills = Vec::with_capacity(90);
    let mut skill_assignments = Vec::with_capacity(90);
    for i in 0..90usize {
        let id = format!("skill-stress-{i:03}");
        let name = match i {
            0 => "👩🏽‍💻 Đặng Thị Ngọc Hân · Q3 Board Deck — FINAL (revised) v12 [approved].md".into(),
            1 => "A".into(),
            2 => "IMG_20250914_183022_HDR_portrait_edited_edited_skill_bundle".into(),
            _ => format!("自动化审查技能 #{i:03} · Rust/TS/SQL 多栈规范"),
        };
        skills.push(DemoSkillMeta {
            id: id.clone(),
            name: name.clone(),
            summary: if i % 3 == 0 {
                String::new() // 缺失摘要边界
            } else {
                format!("第 {i:03} 条极限压力技能描述，用于校验长列表虚拟滚动与截断策略")
            },
            source_path: format!("~/.zenpie/data/skills/{id}/Q3-Board-Deck-FINAL-v12/SKILL.md"),
        });
        skill_assignments.push(Assignment {
            id,
            label: name,
            enabled: i % 3 != 2,
            targets: if i % 3 == 0 {
                Targets::Specific {
                    agents: vec![
                        "opencode".into(),
                        "claude".into(),
                        "codex".into(),
                        "pi".into(),
                    ],
                }
            } else if i % 3 == 1 {
                Targets::Specific {
                    agents: vec!["claude".into()],
                }
            } else {
                Targets::Specific { agents: Vec::new() }
            },
            load_mode: if i % 2 == 0 {
                LoadMode::Static
            } else {
                LoadMode::Dynamic
            },
        });
    }

    skill_assignments.push(Assignment {
        id: "peer-skill:hk-gpu::remote-review".into(),
        label: "Remote Code Review".into(),
        enabled: true,
        targets: Targets::Specific {
            agents: vec!["opencode".into(), "claude".into()],
        },
        load_mode: LoadMode::Dynamic,
    });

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

    let pending_assignments = vec![
        PendingAssignmentChange {
            agent_id: "opencode".into(),
            capability: Capability::Mcp,
            tool_id: "northwind-unbreakable-streamable-http-enterprise-gateway".into(),
            kind: PendingChangeKind::Write,
        },
        PendingAssignmentChange {
            agent_id: "claude".into(),
            capability: Capability::Skills,
            tool_id: "skill-stress-000".into(),
            kind: PendingChangeKind::Remove,
        },
    ];

    let mcp_config = McpConfigDto {
        enabled: true,
        servers: mcp_servers.clone(),
        assignments: mcp_assignments,
        search: SearchConfigDto::default(),
    };

    // 同步预览覆盖：空预览 + 超长行 Diff 预览
    let mut previews = BTreeMap::new();
    previews.insert(
        "agent-codex".into(),
        Preview {
            agent: "agent-codex".into(),
            digest: "empty-preview-digest".into(),
            changes: Vec::new(),
        },
    );
    previews.insert(
        "agent-opencode".into(),
        Preview {
            agent: "agent-opencode".into(),
            digest: "worst-case-preview-digest".into(),
            changes: vec![FileChange {
                path: "~/.config/opencode/opencode.json".into(),
                real: PathBuf::from("/Users/demo/.config/opencode/opencode.json"),
                before: Some("{\n  \"model\": \"old-model\"\n}\n".into()),
                after: Some(format!(
                    "{{\n  \"model\": \"{WORST_CASE_LONG_MODEL_ID}\",\n  \"mcp_url\": \"{WORST_CASE_UNBREAKABLE_MCP_URL}\"\n}}\n"
                )),
            }],
        },
    );

    // 220 条追踪记录：第 0 条制造 999,999 TPS 极值，第 1 条为 0 output_tokens（缺失可选字段），其余覆盖 200+ 滚动列表
    let mut traces = Vec::with_capacity(220);
    traces.push(RequestTrace {
        request_id: "req_worst_999999_tps".into(),
        instance_id: "inst_worst".into(),
        started_at_ms: now_ms - 2_000,
        kind: "inference".into(),
        agent: Some("opencode".into()),
        model: Some(WORST_CASE_LONG_MODEL_ID.into()),
        protocol: Some("anthropic".into()),
        status: 200,
        total_ms: 1_000,
        ttft_ms: Some(0),
        input_tokens: Some(1_000_000),
        output_tokens: Some(999_999),
        actual_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
        hops: vec![TraceHop {
            target: "provider".into(),
            plugin: Some("provider-enterprise".into()),
            provider: Some("enterprise-primary".into()),
            model: Some(WORST_CASE_LONG_MODEL_ID.into()),
            status: Some(200),
            latency_ms: 0,
            outcome: "ok".into(),
            ..TraceHop::default()
        }],
        ..RequestTrace::default()
    });
    // 缺失全部可选字段 + 0ms / 失败状态
    traces.push(RequestTrace {
        request_id: "req_worst_missing_fields".into(),
        instance_id: "inst_worst".into(),
        started_at_ms: now_ms - 4_000,
        kind: "inference".into(),
        agent: None,
        key_id: None,
        model: None,
        protocol: None,
        status: 503,
        total_ms: 0,
        ttft_ms: None,
        input_tokens: None,
        output_tokens: None,
        decision: None,
        error_summary: Some("上游不可达：连接超时".into()),
        ..RequestTrace::default()
    });
    for i in 2..220u64 {
        // 放在窗口外（超过 60s）避免稀释第 0 条的 999,999 TPS 极值，同时保持 220 条完整历史列表
        traces.push(RequestTrace {
            request_id: format!("req_worst_{i:04}"),
            instance_id: "inst_worst".into(),
            started_at_ms: now_ms.saturating_sub(120_000 + i * 1_000),
            kind: if i % 5 == 0 {
                "mcp".into()
            } else {
                "inference".into()
            },
            agent: Some(match i % 5 {
                0 => "opencode".into(),
                1 => "claude".into(),
                2 => "codex".into(),
                3 => "pi".into(),
                _ => "zed".into(),
            }),
            model: Some(if i % 5 == 0 {
                format!("mcp-service-{:03}", i % 120)
            } else {
                WORST_CASE_LONG_MODEL_ID.into()
            }),
            status: if i % 11 == 0 { 429 } else { 200 },
            total_ms: 500 + (i % 7) * 250,
            ttft_ms: if i % 5 == 0 { None } else { Some(120) },
            output_tokens: if i % 5 == 0 || i % 11 == 0 {
                None
            } else {
                Some(64 + i)
            },
            ..RequestTrace::default()
        });
    }

    let fixtures = build_demo_fixtures(now_secs, true);

    DemoDataset {
        mode: DemoMode::WorstCase,
        now_ms,
        gateway_status: GatewayStatus {
            version: "0.4.5".into(),
            instance_id: "inst_worst".into(),
            zone: NetworkZone::Local,
            federation_protocol_version: 1,
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 0,
            safe_mode: true,
            revision: 999_999,
            mcp_enabled: true,
            skills_enabled: true,
            web_search_mode: Default::default(),
        },
        agents,
        providers,
        provider_models,
        keypools,
        key_meta,
        provider_quotas,
        mcp_servers,
        mcp_config,
        skills,
        matrix_rows,
        pending_assignments,
        previews,
        protocol_status: ProtocolStatus {
            active_plugin: None, // 缺失可选字段
            generation: None,
            capabilities: None,
            config: ProtocolConfig::default(),
            active_streams: 0,
            max_instances: 0,
            translations_ok: 999_999,
            translations_failed: 42_000,
        },
        model_policy: ModelPolicyDto::default(),
        router_config: RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: WORST_CASE_LONG_MODEL_ID.into(),
                candidates: vec![RouterCandidateDto {
                    plugin: Some("provider-enterprise".into()),
                    provider: Some("enterprise-primary".into()),
                    pool: Some("enterprise-primary".into()),
                    model: WORST_CASE_LONG_MODEL_ID.into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            }],
            aliases: BTreeMap::new(),
            default_route: None,
        },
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
