use std::collections::BTreeMap;

use zenpie_api::{
    KeyPoolSpec, PoolKeyStatus, PoolStatus, ProviderCapabilityInfo, ProviderModelFetchStatus,
    ProviderModelItem, ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse,
    ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus,
    ProviderQuotaWindow,
};

use super::types::{DemoAgent, DemoKeyMeta};
use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy,
};

pub(super) struct NormalProvidersBundle {
    pub(super) agents: Vec<DemoAgent>,
    pub(super) providers: Vec<ProviderCapabilityInfo>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) key_meta: BTreeMap<(String, String, u64), DemoKeyMeta>,
    pub(super) provider_models: ProviderModelsResponse,
    pub(super) provider_quotas: ProviderQuotaResponse,
}

pub(super) fn build_normal_agents_and_providers(now_secs: u64) -> NormalProvidersBundle {
    let agents = vec![
        DemoAgent {
            agent_id: "opencode".into(),
            plugin_id: "agent-opencode".into(),
            name: "OpenCode".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-opencode-20261209-01".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.config/opencode/AGENTS.md".into()),
                workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: vec!["local-sqlite".into()],
                private_skill_names: Vec::new(),
                managed_skill_names: vec!["rust-review".into(), "docstrata".into()],
                skills_dir: Some("~/.config/opencode/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("claude-sonnet-4-6".into()),
                backup_model: Some("gpt-5.4".into()),
                reasoning_effort: Some("medium".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.config/opencode/opencode.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "claude".into(),
            plugin_id: "agent-claude".into(),
            name: "Claude Code".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-claude-20261209-03".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.claude/CLAUDE.md".into()),
                workspace_path: Some("$WORKSPACE/CLAUDE.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: false,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: vec!["personal-notes".into()],
                managed_skill_names: vec!["rust-review".into(), "verify-test".into()],
                skills_dir: Some("~/.claude/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::FullTakeover,
                default_model: Some("claude-opus-4-6".into()),
                backup_model: Some("claude-sonnet-4-6".into()),
                reasoning_effort: Some("high".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.claude.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "codex".into(),
            plugin_id: "agent-codex".into(),
            name: "Codex".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-codex-20261209-02".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.codex/AGENTS.md".into()),
                workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: Vec::new(),
                managed_skill_names: vec!["verify-test".into()],
                skills_dir: Some("~/.codex/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("gpt-5.4".into()),
                reasoning_effort: Some("high".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.codex/config.toml".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "pi".into(),
            plugin_id: "agent-pi".into(),
            name: "Pi".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-pi-20261209-01".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.pi/agent/AGENTS.md".into()),
                workspace_path: None,
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: false,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: Vec::new(),
                managed_skill_names: vec!["docstrata".into()],
                skills_dir: Some("~/.pi/agent/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("gpt-5.4".into()),
                reasoning_effort: Some("medium".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.pi/agent/models.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "zed".into(),
            plugin_id: "agent-zed".into(),
            name: "Zed".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-zed-20261209-01".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("$CONFIG_DIR/zed/AGENTS.md".into()),
                workspace_path: Some("$WORKSPACE/.rules".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: Vec::new(),
                managed_skill_names: Vec::new(),
                skills_dir: None,
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                sync_skills: false,
                default_model: Some("claude-sonnet-4-6".into()),
                reasoning_effort: Some("medium".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("$CONFIG_DIR/zed/settings.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "dsh".into(),
            plugin_id: "agent-dsh".into(),
            name: "Dsh".into(),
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
            config_path: Some("$CONFIG_DIR/dsh/config.toml".into()),
            pending_sync: false,
        },
    ];

    let providers = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "Standard Providers".into(),
            provider_id: "anthropic".into(),
            name: "Anthropic".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(false),
            protocols: vec!["anthropic".into()],
            supports_custom_instances: true,
            default_base_url: Some("https://api.anthropic.com".into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-zenmux".into(),
            plugin_name: "ZenMux".into(),
            provider_id: "zenmux-builder".into(),
            name: "ZenMux Builder".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: Some("zenmux-management".into()),
            protocols: vec!["anthropic".into(), "openai_chat".into()],
            default_base_url: Some("https://zenmux.ai/api/v1".into()),
            extra_pools: vec![KeyPoolSpec {
                pool: "zenmux-management".into(),
                label: "管理密钥".into(),
                description: Some("用于按需查询订阅配额与滚动窗口".into()),
                purpose: Some("quota".into()),
                optional: true,
                prefixes: vec!["sk-mg-".into()],
                console_url: Some("https://zenmux.ai/settings/keys".into()),
            }],
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "Standard Providers".into(),
            provider_id: "openai".into(),
            name: "OpenAI".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into(), "openai_responses".into()],
            supports_custom_instances: true,
            default_base_url: Some("https://api.openai.com/v1".into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-minimax".into(),
            plugin_name: "MiniMax".into(),
            provider_id: "minimax-cn".into(),
            name: "MiniMax CN".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into(), "anthropic".into()],
            default_base_url: Some("https://api.minimaxi.com/v1".into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-copilot".into(),
            plugin_name: "GitHub Copilot".into(),
            provider_id: "github-copilot".into(),
            name: "GitHub Copilot".into(),
            auth: vec!["oauth_device".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into()],
            default_base_url: Some("https://api.githubcopilot.com".into()),
            ..ProviderCapabilityInfo::default()
        },
    ];

    let keypools = vec![
        PoolStatus {
            plugin: "provider-std".into(),
            pool: "anthropic".into(),
            strategy: "failover".into(),
            keys: vec![
                PoolKeyStatus {
                    id: 1,
                    label: "主账户（生产）".into(),
                    masked: "sk-a••••9f2a".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                },
                PoolKeyStatus {
                    id: 2,
                    label: "备用账户".into(),
                    masked: "sk-a••••3c1d".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 1,
                },
                PoolKeyStatus {
                    id: 3,
                    label: "旧测试密钥（已停用）".into(),
                    masked: "sk-a••••7e0b".into(),
                    health: "invalid".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 2,
                },
            ],
        },
        PoolStatus {
            plugin: "provider-zenmux".into(),
            pool: "zenmux-builder".into(),
            strategy: "failover".into(),
            keys: vec![
                PoolKeyStatus {
                    id: 1,
                    label: "Builder 主密钥".into(),
                    masked: "zm-b••••4a8c".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                },
                PoolKeyStatus {
                    id: 2,
                    label: "Builder 备用 1".into(),
                    masked: "zm-b••••8d2f".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 1,
                },
                PoolKeyStatus {
                    id: 3,
                    label: "Builder 备用 2".into(),
                    masked: "zm-b••••1b6e".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 2,
                },
            ],
        },
        PoolStatus {
            plugin: "provider-std".into(),
            pool: "openai".into(),
            strategy: "round_robin".into(),
            keys: vec![
                PoolKeyStatus {
                    id: 1,
                    label: "OpenAI 节点 A".into(),
                    masked: "sk-p••••5m9q".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 2,
                    priority: 0,
                },
                PoolKeyStatus {
                    id: 2,
                    label: "OpenAI 节点 B".into(),
                    masked: "sk-p••••2k4x".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                },
            ],
        },
        PoolStatus {
            plugin: "provider-minimax".into(),
            pool: "minimax-cn".into(),
            strategy: "failover".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "MiniMax 默认".into(),
                masked: "mm-c••••6t3v".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        },
    ];

    let mut key_meta = BTreeMap::new();
    key_meta.insert(
        ("provider-std".into(), "anthropic".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 1_284,
            latency_ms: Some(218),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "anthropic".into(), 2),
        DemoKeyMeta {
            disabled: false,
            requests: 94,
            latency_ms: Some(246),
            last_error: None,
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "anthropic".into(), 3),
        DemoKeyMeta {
            disabled: true,
            requests: 0,
            latency_ms: None,
            last_error: Some("已由用户手动停用".into()),
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-zenmux".into(), "zenmux-builder".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 612,
            latency_ms: Some(186),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-zenmux".into(), "zenmux-builder".into(), 2),
        DemoKeyMeta {
            disabled: false,
            requests: 178,
            latency_ms: Some(205),
            last_error: None,
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-zenmux".into(), "zenmux-builder".into(), 3),
        DemoKeyMeta {
            disabled: false,
            requests: 12,
            latency_ms: Some(231),
            last_error: None,
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "openai".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 486,
            latency_ms: Some(164),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "openai".into(), 2),
        DemoKeyMeta {
            disabled: false,
            requests: 243,
            latency_ms: Some(179),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-minimax".into(), "minimax-cn".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 0,
            latency_ms: Some(148),
            last_error: None,
            is_primary_active: true,
        },
    );

    let provider_models = ProviderModelsResponse {
        ttl_secs: 1800,
        updated_at: now_secs - 120,
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                pool: "anthropic".into(),
                protocols: vec!["anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-opus-4-6".into(),
                        name: "Claude Opus 4.6".into(),
                        owned_by: Some("anthropic".into()),
                        protocols: vec!["anthropic".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(1_000_000),
                            output: Some(128_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec![
                            "low".into(),
                            "medium".into(),
                            "high".into(),
                            "max".into(),
                        ],
                        default_reasoning_effort: Some("high".into()),
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "claude-sonnet-4-6".into(),
                        name: "Claude Sonnet 4.6".into(),
                        owned_by: Some("anthropic".into()),
                        protocols: vec!["anthropic".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(64_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        default_reasoning_effort: Some("medium".into()),
                        ..ProviderModelItem::default()
                    },
                ],
                fetched_at: now_secs - 120,
                latency_ms: 214,
                enabled_count: 2,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder".into(),
                pool: "zenmux-builder".into(),
                protocols: vec!["anthropic".into(), "openai_chat".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-opus-4-6".into(),
                        name: "Claude Opus 4.6 (ZenMux)".into(),
                        owned_by: Some("zenmux".into()),
                        protocols: vec!["anthropic".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(1_000_000),
                            output: Some(128_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        default_reasoning_effort: Some("high".into()),
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "claude-sonnet-4-6".into(),
                        name: "Claude Sonnet 4.6 (ZenMux)".into(),
                        owned_by: Some("zenmux".into()),
                        protocols: vec!["anthropic".into(), "openai_chat".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(64_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        default_reasoning_effort: Some("medium".into()),
                        ..ProviderModelItem::default()
                    },
                ],
                fetched_at: now_secs - 90,
                latency_ms: 192,
                enabled_count: 2,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                pool: "openai".into(),
                protocols: vec!["openai_chat".into(), "openai_responses".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "gpt-5.4".into(),
                    name: "GPT-5.4".into(),
                    owned_by: Some("openai".into()),
                    protocols: vec!["openai_chat".into(), "openai_responses".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(400_000),
                        output: Some(128_000),
                    }),
                    enabled: true,
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_reasoning_effort: Some("high".into()),
                    ..ProviderModelItem::default()
                }],
                fetched_at: now_secs - 180,
                latency_ms: 164,
                enabled_count: 1,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-cn".into(),
                label: "MiniMax CN".into(),
                pool: "minimax-cn".into(),
                protocols: vec!["openai_chat".into(), "anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "MiniMax-M5".into(),
                    name: "MiniMax M5".into(),
                    owned_by: Some("minimax".into()),
                    protocols: vec!["openai_chat".into(), "anthropic".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(256_000),
                        output: Some(64_000),
                    }),
                    enabled: true,
                    ..ProviderModelItem::default()
                }],
                fetched_at: now_secs - 300,
                latency_ms: 148,
                enabled_count: 1,
                ..ProviderModelsEntry::default()
            },
        ],
        routes_added: Vec::new(),
    };

    let provider_quotas = ProviderQuotaResponse {
        fetched_at: now_secs - 35,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: ProviderQuotaStatus::Unsupported,
                message: Some("Anthropic 密钥模式不提供额度查询接口".into()),
                latency_ms: 0,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder".into(),
                quota_pool: Some("zenmux-management".into()),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("zenmux-builder".into()),
                    label: Some("ZenMux Builder Plan".into()),
                    tier: Some("pro".into()),
                    unit: Some("Flows".into()),
                    account_status: Some("healthy".into()),
                    healthy: Some(true),
                    warning: None,
                    windows: vec![
                        // 已用 34% -> 剩余 66%（健康充裕，不触发顶部告警色点）
                        ProviderQuotaWindow {
                            name: "5 小时".into(),
                            used: Some(34.0),
                            limit: Some(100.0),
                            usage_percent: Some(34.0),
                            resets_at: Some("2026-12-09T19:00:00Z".into()),
                            remaining_resets: Some(2),
                            ..ProviderQuotaWindow::default()
                        },
                        ProviderQuotaWindow {
                            name: "本月".into(),
                            used: Some(210.0),
                            limit: Some(500.0),
                            usage_percent: Some(42.0),
                            ..ProviderQuotaWindow::default()
                        },
                    ],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 196,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("payg".into()),
                    label: Some("OpenAI API".into()),
                    currency: Some("usd".into()),
                    balance: Some(78.40),
                    display: Some("$78.40".into()),
                    healthy: Some(true),
                    windows: vec![ProviderQuotaWindow {
                        name: "月度预算".into(),
                        used: Some(21.60),
                        limit: Some(100.0),
                        usage_percent: Some(21.6),
                        ..ProviderQuotaWindow::default()
                    }],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 172,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-cn".into(),
                label: "MiniMax CN".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("minimax-cn".into()),
                    label: Some("MiniMax CN".into()),
                    unit: Some("Prompts".into()),
                    healthy: Some(true),
                    windows: vec![ProviderQuotaWindow {
                        name: "5 小时".into(),
                        used: Some(9.0),
                        limit: Some(100.0),
                        usage_percent: Some(9.0),
                        ..ProviderQuotaWindow::default()
                    }],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 141,
                ..ProviderQuotaEntry::default()
            },
        ],
    };

    NormalProvidersBundle {
        agents,
        providers,
        keypools,
        key_meta,
        provider_models,
        provider_quotas,
    }
}
