use std::collections::BTreeMap;
use std::sync::Arc;

use zenpie_agent::skills_discovery;
use zenpie_api::{
    ActionSpec, CapabilityDiff, ConfigSchema, FieldKind, FieldSpec, InferenceModelItem, KeySummary,
    LogEntry, LogFileInfo, ModelProviderOrigin, NetworkConfigDto, NetworkZone, PeerHealth,
    PeerInfo, PluginUiDescribe, PluginUpdateDiff, PluginUpdateStatus, ProviderModelLimit,
    RegistryEntryInfo, RegistrySlot, SelectOption, StatusItem, StatusTone as DeclStatusTone,
    StatusView, StorageStats, SyncConfigDto, SyncConflictItem, SyncStatus, ZoneProfile,
    mcp_registry,
};

use crate::plugins::{
    ApprovalDialogModel, CatalogPluginRow, ExclusiveSlotRow, InstalledPluginRow,
    LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
};

pub(super) struct DemoExtraFixtures {
    pub(super) detailed_models: Vec<InferenceModelItem>,
    pub(super) provider_std_settings: serde_json::Value,
    pub(super) demo_mcp_registry: Vec<mcp_registry::Listing>,
    pub(super) demo_skills_search: Vec<skills_discovery::SearchHit>,
    pub(super) demo_sample_skill_review: Option<Arc<skills_discovery::Review>>,
    pub(super) local_plugins: LocalPluginsSnapshot,
    pub(super) remote_catalog: RemoteCatalogSnapshot,
    pub(super) sample_approval: Option<ApprovalDialogModel>,
    pub(super) demo_plugin_ui: BTreeMap<String, (PluginUiDescribe, Option<StatusView>)>,
    pub(super) peers: Vec<PeerInfo>,
    pub(super) api_keys: Vec<KeySummary>,
    pub(super) admin_keys: Vec<KeySummary>,
    pub(super) zone_profiles: Vec<ZoneProfile>,
    pub(super) log_files: Vec<LogFileInfo>,
    pub(super) logs: Vec<LogEntry>,
    pub(super) storage: Option<StorageStats>,
    pub(super) network_config: NetworkConfigDto,
    pub(super) sync_status: SyncStatus,
    pub(super) demo_sync_ssh_pubkey: Option<String>,
    pub(super) demo_sync_snapshot_json: String,
    pub(super) demo_drift_paths: BTreeMap<String, String>,
}

pub(super) fn build_demo_fixtures(now_secs: u64, worst_case: bool) -> DemoExtraFixtures {
    let detailed_models = vec![
        InferenceModelItem {
            id: "claude-sonnet-4-6".into(),
            owned_by: "zenpie".into(),
            providers: vec![
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                },
                ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux-builder".into(),
                    label: "ZenMux Builder".into(),
                },
            ],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_reasoning_effort: Some("medium".into()),
            limit: Some(ProviderModelLimit {
                context: Some(200_000),
                output: Some(64_000),
            }),
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "claude-opus-4-6".into(),
            owned_by: "zenpie".into(),
            providers: vec![
                ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux-builder".into(),
                    label: "ZenMux Builder".into(),
                },
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                },
            ],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
            default_reasoning_effort: Some("high".into()),
            limit: Some(ProviderModelLimit {
                context: Some(524_288),
                output: Some(128_000),
            }),
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "gpt-5.4".into(),
            owned_by: "OpenAI".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "openai".into(),
                label: "OpenAI".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_reasoning_effort: Some("high".into()),
            limit: Some(ProviderModelLimit {
                context: Some(400_000),
                output: Some(128_000),
            }),
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "hk-gpu/deepseek-r1".into(),
            owned_by: "peer:hk-gpu".into(),
            zone: Some("external".into()),
            env: Some("香港 GPU".into()),
            translated: false,
            providers: Vec::new(),
            reasoning_efforts: vec!["medium".into(), "high".into()],
            default_reasoning_effort: Some("high".into()),
            limit: Some(ProviderModelLimit {
                context: Some(128_000),
                output: Some(32_768),
            }),
            ..InferenceModelItem::default()
        },
    ];

    let provider_std_settings = serde_json::json!({
        "instances": [
            {
                "id": "deepseek",
                "label": "DeepSeek",
                "protocol": "openai",
                "base_url": "https://api.deepseek.com/v1"
            }
        ]
    });

    let demo_mcp_registry = vec![
        mcp_registry::Listing {
            name: "io.github.upstash/context7".into(),
            version: "1.4.2".into(),
            title: "Context7".into(),
            description: "实时查询最新开源框架与库文档".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
        mcp_registry::Listing {
            name: "com.github/github-mcp-server".into(),
            version: "2.1.0".into(),
            title: "GitHub MCP".into(),
            description: "读写仓库 Issue、PR 与代码搜索".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
        mcp_registry::Listing {
            name: "com.notion/mcp".into(),
            version: "1.0.8".into(),
            title: "Notion".into(),
            description: "检索并编辑 Notion 文档与数据库".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
        mcp_registry::Listing {
            name: "io.sentry/sentry-mcp".into(),
            version: "0.9.3".into(),
            title: "Sentry".into(),
            description: "查询线上异常堆栈与发布健康度".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
    ];

    let demo_skills_search = vec![
        skills_discovery::SearchHit {
            name: "rust-review".into(),
            repository: "ZenAppDev/zenpie-skills".into(),
            skill_id: "rust-review".into(),
        },
        skills_discovery::SearchHit {
            name: "security-audit".into(),
            repository: "ZenAppDev/zenpie-skills".into(),
            skill_id: "security-audit".into(),
        },
        skills_discovery::SearchHit {
            name: "gpui-polish".into(),
            repository: "ZenAppDev/zenpie-skills".into(),
            skill_id: "gpui-polish".into(),
        },
    ];

    let demo_sample_skill_review = skills_discovery::review_from_files(
        "https://github.com/ZenAppDev/zenpie-skills",
        "skills/security-audit",
        BTreeMap::from([
            (
                "SKILL.md".into(),
                "---\nname: security-audit\ndescription: 检查权限边界、密钥脱敏与出站主机白名单。\n---\n\n# Security Audit\n\n1. 核对所有外部请求是否经过出站主机白名单。\n2. 确认日志与错误摘要中不含明文凭据。\n".into(),
            ),
            (
                "references/checklist.md".into(),
                "- 禁止明文密钥落盘\n- 校验 SHA-256 摘要\n".into(),
            ),
        ]),
    )
    .ok()
    .map(Arc::new);

    let mut local_plugins = LocalPluginsSnapshot {
        installed: vec![
            InstalledPluginRow {
                id: "mcp-hub".into(),
                name: "MCP Hub".into(),
                version: "1.2.0".into(),
                kind: "wasm".into(),
                slots: vec!["mcp".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("2233445566778899aabbccddeeff0011".into()),
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "use_slots": ["mcp"]
                }),
            },
            InstalledPluginRow {
                id: "skills-hub".into(),
                name: "Skills Hub".into(),
                version: "1.2.0".into(),
                kind: "wasm".into(),
                slots: vec!["skills".into()],
                host: PluginHost::Local,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("3344556677889900aabbccddeeff1122".into()),
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "use_slots": ["skills"]
                }),
            },
            InstalledPluginRow {
                id: "provider-std".into(),
                name: "Standard Providers".into(),
                version: "1.2.0".into(),
                kind: "wasm".into(),
                slots: vec!["provider".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("a1b2c3d4e5f60718293a4b5c6d7e8f90".into()),
                update: None,
                can_rollback: true,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "http_allow_hosts": ["api.anthropic.com", "api.openai.com", "api.deepseek.com"]
                }),
            },
            InstalledPluginRow {
                id: "provider-zenmux".into(),
                name: "ZenMux".into(),
                version: "1.1.0".into(),
                kind: "wasm".into(),
                slots: vec!["provider".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("11223344556677889900aabbccddeeff".into()),
                update: Some(PluginUpdateStatus::UpdateAvailable {
                    id: "provider-zenmux".into(),
                    installed: "1.1.0".into(),
                    latest: "1.2.0".into(),
                    summary: Some("支持流式推理计数透传".into()),
                    changelog_url: None,
                }),
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "http_allow_hosts": ["zenmux.ai"]
                }),
            },
            InstalledPluginRow {
                id: "middleware-redact".into(),
                name: "PII Redact Middleware".into(),
                version: "1.0.2".into(),
                kind: "wasm".into(),
                slots: vec!["middleware".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("99887766554433221100ffeeddccbbaa".into()),
                update: None,
                can_rollback: true,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "use_slots": ["middleware"]
                }),
            },
            InstalledPluginRow {
                id: "observer-audit".into(),
                name: "Local Audit Observer".into(),
                version: "1.0.1".into(),
                kind: "wasm".into(),
                slots: vec!["observer".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("7766554433221100ffeeddccbbaa9988".into()),
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "use_slots": ["observer"]
                }),
            },
            InstalledPluginRow {
                id: "agent-claude".into(),
                name: "Claude Code Adapter".into(),
                version: "1.0.4".into(),
                kind: "wasm".into(),
                slots: vec!["agent".into()],
                host: PluginHost::Local,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("fedcba98765432100123456789abcdef".into()),
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "agent_paths": ["~/.claude.json", "~/.claude/CLAUDE.md", "~/.claude/skills/**"]
                }),
            },
        ],
        exclusive_slots: vec![
            ExclusiveSlotRow {
                slot: "router".into(),
                host: PluginHost::Gateway,
                active_id: Some("router-core".into()),
                candidates: vec!["router-core".into()],
            },
            ExclusiveSlotRow {
                slot: "protocol".into(),
                host: PluginHost::Gateway,
                active_id: Some("protocol-core".into()),
                candidates: vec!["protocol-core".into()],
            },
            ExclusiveSlotRow {
                slot: "mcp".into(),
                host: PluginHost::Gateway,
                active_id: Some("mcp-hub".into()),
                candidates: vec!["mcp-hub".into()],
            },
            ExclusiveSlotRow {
                slot: "skills".into(),
                host: PluginHost::Local,
                active_id: Some("skills-hub".into()),
                candidates: vec!["skills-hub".into()],
            },
        ],
        update_count: 1,
    };

    let mut remote_catalog = RemoteCatalogSnapshot {
        catalog: vec![
            CatalogPluginRow {
                source_id: "official".into(),
                entry: RegistryEntryInfo {
                    id: "observer-otlp".into(),
                    name: "OTLP Telemetry Observer".into(),
                    description: "将推理与 MCP 追踪导出至 OpenTelemetry 后端".into(),
                    license: Some("Apache-2.0".into()),
                    path: "plugins/observer-otlp".into(),
                    version: "1.1.0".into(),
                    tag: "observer-otlp-v1.1.0".into(),
                    abi_version: "1.1".into(),
                    decl_version: Some("1.1".into()),
                    min_host_version: Some("0.4.0".into()),
                    kind: "wasm".into(),
                    targets: vec!["wasm32-unknown-unknown".into()],
                    slots: vec![RegistrySlot {
                        slot: "observer".into(),
                        cardinality: "multi".into(),
                    }],
                    download_url: "https://github.com/ZenAppDev/zenpie-plugins/releases/download/observer-otlp-v1.1.0/observer-otlp.tar.gz".into(),
                    sha256: "3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a".into(),
                    published_at: "2026-12-08T10:00:00Z".into(),
                    summary: Some("支持批量压缩与熔断降级".into()),
                    changelog_url: None,
                    deprecated: None,
                },
                host: PluginHost::Gateway,
                installed: false,
                new_in_registry: true,
                incompatible: None,
            },
            CatalogPluginRow {
                source_id: "official".into(),
                entry: RegistryEntryInfo {
                    id: "provider-copilot".into(),
                    name: "GitHub Copilot Provider".into(),
                    description: "通过 OAuth 设备码接入 GitHub Copilot 模型订阅".into(),
                    license: Some("Apache-2.0".into()),
                    path: "plugins/provider-copilot".into(),
                    version: "1.3.0".into(),
                    tag: "provider-copilot-v1.3.0".into(),
                    abi_version: "1.1".into(),
                    decl_version: Some("1.1".into()),
                    min_host_version: Some("0.4.0".into()),
                    kind: "wasm".into(),
                    targets: vec!["wasm32-unknown-unknown".into()],
                    slots: vec![RegistrySlot {
                        slot: "provider".into(),
                        cardinality: "multi".into(),
                    }],
                    download_url: "https://github.com/ZenAppDev/zenpie-plugins/releases/download/provider-copilot-v1.3.0/provider-copilot.tar.gz".into(),
                    sha256: "7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b".into(),
                    published_at: "2026-12-07T08:30:00Z".into(),
                    summary: Some("支持订阅配额查询与自动刷新令牌".into()),
                    changelog_url: None,
                    deprecated: None,
                },
                host: PluginHost::Gateway,
                installed: false,
                new_in_registry: false,
                incompatible: None,
            },
        ],
        new_count: 1,
        last_synced_at: Some(now_secs.saturating_sub(420)),
        stale: false,
        sources: Vec::new(),
    };

    if worst_case {
        local_plugins.installed.push(InstalledPluginRow {
            id: "tools-media".into(),
            name: "Media Tools".into(),
            version: "1.0.3".into(),
            kind: "wasm".into(),
            slots: vec!["tools".into()],
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: Some("44556677889900aabbccddeeff112233".into()),
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: serde_json::json!({
                "use_slots": ["tools"]
            }),
        });
        local_plugins.installed.push(InstalledPluginRow {
            id: "middleware-enterprise-audit-compliance-extremely-long-plugin-identifier-2026".into(),
            name: "Enterprise Audit & Compliance Telemetry Guardrail 插件 · مراقب الامتثال السحابي 🔐".into(),
            version: "2.14.9-rc.4+build.20261209".into(),
            kind: "wasm".into(),
            slots: vec!["middleware".into(), "observer".into()],
            host: PluginHost::Gateway,
            source: "corp-internal-mirror".into(),
            enabled: true,
            active: true,
            state_label: "待权限确认".into(),
            sha256: Some("中文摘要前缀9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b".into()),
            update: None,
            can_rollback: true,
            pinned: true,
            pending_reasons: vec![
                "新增出站域名 audit-collector.ap-southeast-1.enterprise.internal.example.com 需要人工复核".into(),
            ],
            capabilities: serde_json::json!({
                "http_allow_hosts": [
                    "audit-collector.ap-southeast-1.enterprise.internal.example.com",
                    "siem-ingest-primary.northwind-security-ops.internal"
                ]
            }),
        });
        remote_catalog.catalog.push(CatalogPluginRow {
            source_id: "official".into(),
            entry: RegistryEntryInfo {
                id: "observer-clickhouse-hyper-scale-distributed-tracing-exporter".into(),
                name: "ClickHouse 超大规模分布式追踪与多语种日志导出器 — مراقب القياسات السحابية 🚀".into(),
                description: "将每条推理请求、工具调用、重试回退与跨区域远程节点延迟以零拷贝批次推送至自托管 ClickHouse / OpenTelemetry 集群，并支持自定义字段脱敏与按租户限流告警。".into(),
                license: Some("Apache-2.0 OR MIT".into()),
                path: "plugins/observer-clickhouse-hyper-scale-distributed-tracing-exporter".into(),
                version: "3.18.0-beta.2".into(),
                tag: "observer-clickhouse-v3.18.0-beta.2".into(),
                abi_version: "1.1".into(),
                decl_version: Some("1.1".into()),
                min_host_version: Some("0.4.0".into()),
                kind: "wasm".into(),
                targets: vec!["wasm32-unknown-unknown".into()],
                slots: vec![RegistrySlot {
                    slot: "observer".into(),
                    cardinality: "multi".into(),
                }],
                download_url: "https://github.com/ZenAppDev/zenpie-plugins/releases/download/observer-clickhouse-v3.18.0-beta.2/observer-clickhouse-hyper-scale-distributed-tracing-exporter-wasm32.tar.gz".into(),
                sha256: "e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8".into(),
                published_at: "2026-12-09T14:22:00Z".into(),
                summary: Some("极端长描述压测：支持百万级事件吞吐、断网本地环形缓冲与阿拉伯语/中日韩日志字段完整透传。".into()),
                changelog_url: Some("https://github.com/ZenAppDev/zenpie-plugins/releases/tag/observer-clickhouse-v3.18.0-beta.2".into()),
                deprecated: None,
            },
            host: PluginHost::Gateway,
            installed: false,
            new_in_registry: true,
            incompatible: None,
        });
        remote_catalog.new_count += 1;
    }

    let sample_approval = Some(ApprovalDialogModel::from_diff(
        PluginUpdateDiff {
            id: "observer-otlp".into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
            from_version: None,
            to_version: "1.1.0".into(),
            old_combined_sha256: None,
            new_combined_sha256: "3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a"
                .into(),
            package_sha256: "7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d"
                .into(),
            kind: "wasm".into(),
            kind_escalated: false,
            requires_individual_confirmation: true,
            added: CapabilityDiff {
                http_allow_hosts: vec!["otlp.example.com".into()],
                allow_private_network: false,
                use_slots: vec!["observer".into()],
                storage: false,
                agent_paths: Vec::new(),
                probe_binaries: Vec::new(),
            },
            capabilities: serde_json::Value::Null,
        },
        PluginHost::Gateway,
    ));

    let redact_status = StatusView {
        summary: Some("已启用脱敏与响应还原（ADR-0015）".into()),
        tone: DeclStatusTone::Ok,
        items: vec![
            StatusItem {
                label: "脱敏规则".into(),
                value: "Email / 手机号 / API Key".into(),
                tone: DeclStatusTone::Neutral,
                mono: false,
            },
            StatusItem {
                label: "累计脱敏".into(),
                value: "148 次".into(),
                tone: DeclStatusTone::Ok,
                mono: true,
            },
        ],
        notices: Vec::new(),
    };
    let redact_describe = PluginUiDescribe {
        layout: None,
        nodes: Vec::new(),
        config_schema: Some(ConfigSchema {
            title: Some("隐私脱敏设置".into()),
            description: Some("在请求离开本机前替换敏感字段，并在收到响应后自动还原。".into()),
            fields: vec![
                FieldSpec {
                    key: "restore_response".into(),
                    label: "响应自动还原".into(),
                    description: Some("将脱敏占位符还原为原始值返回给本机 Agent".into()),
                    kind: FieldKind::Bool,
                    default: Some(serde_json::json!(true)),
                    ..FieldSpec::default()
                },
                FieldSpec {
                    key: "mode".into(),
                    label: "脱敏强度".into(),
                    kind: FieldKind::Select {
                        options: vec![
                            SelectOption {
                                value: "standard".into(),
                                label: "标准（密钥与邮箱）".into(),
                                description: None,
                            },
                            SelectOption {
                                value: "strict".into(),
                                label: "严格（含内网 IP 与路径）".into(),
                                description: None,
                            },
                        ],
                    },
                    default: Some(serde_json::json!("standard")),
                    ..FieldSpec::default()
                },
                FieldSpec {
                    key: "custom_patterns".into(),
                    label: "自定义敏感前缀".into(),
                    placeholder: Some("corp_secret_".into()),
                    kind: FieldKind::StringList,
                    ..FieldSpec::default()
                },
            ],
            ..ConfigSchema::default()
        }),
        actions: vec![ActionSpec {
            id: "test_redact".into(),
            label: "运行脱敏自检".into(),
            description: Some("使用内置样本验证脱敏与还原往返一致性".into()),
            ..ActionSpec::default()
        }],
        status: Some(redact_status.clone()),
    };
    let mut demo_plugin_ui = BTreeMap::new();
    demo_plugin_ui.insert(
        "middleware-redact".into(),
        (redact_describe, Some(redact_status)),
    );

    let mut peers = vec![PeerInfo {
        id: "hk-gpu".into(),
        name: "香港 GPU".into(),
        zone: NetworkZone::External,
        env: Some("香港".into()),
        inference_url: "https://hk-gpu.example.com:3625".into(),
        enabled: true,
        health: PeerHealth::Online,
        latency_ms: Some(38),
        model_count: 2,
        mcp_tool_count: 3,
        ..PeerInfo::default()
    }];
    if worst_case {
        peers.push(PeerInfo {
            id: "corp-intranet-gpu-01".into(),
            name: "公司机房 GPU · Northwind Internal · خادم الرسوميات".into(),
            zone: NetworkZone::Intranet,
            env: Some("内网集群".into()),
            inference_url: "https://gpu-cluster-east-01.production-ai-gateway.northwind-enterprise.internal.example.com:3625/v1/inference".into(),
            enabled: true,
            health: PeerHealth::Degraded,
            latency_ms: Some(980),
            model_count: 14,
            mcp_tool_count: 8,
            ..PeerInfo::default()
        });
        peers.push(PeerInfo {
            id: "ipv6-tokyo-lab".into(),
            name: "东京 IPv6 实验节点 — 超长节点名称验证文本省略与悬停完整展示".into(),
            zone: NetworkZone::External,
            env: Some("ap-northeast-1".into()),
            inference_url: "https://[2001:db8:85a3::8a2e:370:7334]:3625".into(),
            enabled: true,
            health: PeerHealth::Unreachable,
            latency_ms: Some(100_000),
            model_count: 42,
            mcp_tool_count: 19,
            ..PeerInfo::default()
        });
    }

    let api_keys = vec![
        KeySummary {
            id: "key_claude".into(),
            label: "Desktop Sync (claude)".into(),
            agent: Some("claude".into()),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: now_secs.saturating_sub(86_400 * 5),
        },
        KeySummary {
            id: "key_opencode".into(),
            label: "Desktop Sync (opencode)".into(),
            agent: Some("opencode".into()),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::External],
            allowed_envs: Vec::new(),
            profile: None,
            created_at: now_secs.saturating_sub(86_400 * 3),
        },
    ];
    let admin_keys = vec![KeySummary {
        id: "adm_local_desktop".into(),
        label: "本机桌面端管理密钥".into(),
        agent: None,
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: now_secs.saturating_sub(86_400 * 14),
    }];
    let zone_profiles = vec![ZoneProfile {
        id: "local-intranet".into(),
        label: "仅本机与内网".into(),
        allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
        allowed_envs: vec!["公司".into()],
    }];

    let mut log_files = vec![
        LogFileInfo {
            name: "zenpied-runtime.2026-12-09.log".into(),
            path: "~/.zenpie/logs/zenpied-runtime.2026-12-09.log".into(),
            size_bytes: 184_320,
            modified_at: now_secs.saturating_sub(12),
        },
        LogFileInfo {
            name: "zenpie-desktop.2026-12-09.log".into(),
            path: "~/.zenpie/logs/zenpie-desktop.2026-12-09.log".into(),
            size_bytes: 42_190,
            modified_at: now_secs.saturating_sub(45),
        },
    ];
    let mut logs = vec![
        LogEntry {
            ts: now_secs.saturating_sub(15),
            plugin: "router-core".into(),
            level: "info".into(),
            target: "zenpie_core::router".into(),
            message: "claude-sonnet-4-6 -> provider-std/anthropic (200, 38ms)".into(),
        },
        LogEntry {
            ts: now_secs.saturating_sub(95),
            plugin: "provider-std".into(),
            level: "warn".into(),
            target: "zenpie_core::keypool".into(),
            message: "anthropic 主密钥收到 429，请求已自动切换至备用供应商 zenmux-builder".into(),
        },
        LogEntry {
            ts: now_secs.saturating_sub(118),
            plugin: "federation".into(),
            level: "error".into(),
            target: "zenpie_core::peer".into(),
            message: "远程节点 hk-gpu 请求超时（502 Bad Gateway，5004ms）".into(),
        },
    ];
    let storage = if worst_case {
        log_files.push(LogFileInfo {
            name: "zenpied-archive-2026-12-01-through-2026-12-08-compressed-diagnostic-bundle.log".into(),
            path: "~/.zenpie/logs/archive/zenpied-archive-2026-12-01-through-2026-12-08-compressed-diagnostic-bundle.log".into(),
            size_bytes: 1_820_000_000,
            modified_at: now_secs.saturating_sub(3_600 * 6),
        });
        for i in 0..22u64 {
            let (level, plugin, target, message) = match i % 4 {
                0 => (
                    "error",
                    "provider-std",
                    "zenpie_core::upstream::retry_pipeline",
                    format!(
                        "req_wc_{i:02}: upstream https://api.enterprise-gateway-east-01.internal.example.com/v1/chat/completions returned HTTP 503 Service Unavailable after 3 retries (circuit_breaker=half_open, pool=anthropic-enterprise-primary, elapsed={}ms)",
                        1200 + i * 310
                    ),
                ),
                1 => (
                    "warn",
                    "mcp-hub",
                    "zenpie_mcp::streamable_http",
                    format!(
                        "req_wc_{i:02}: MCP server context7-enterprise-mirror slow response ({}ms), session re-negotiated with header X-Trace-Id=00-4bf92f3577b34da6a3ce929d0e0e4736-{i:016x}-01",
                        4800 + i * 190
                    ),
                ),
                2 => (
                    "info",
                    "federation",
                    "zenpie_core::peer::ipv6",
                    format!(
                        "req_wc_{i:02}: forwarded model hk-gpu/deepseek-r1 via [2001:db8:85a3::8a2e:370:7334]:3625 — سجل التدقيق السحابي #{i:02} (200 OK, ttft={}ms)",
                        92 + i * 7
                    ),
                ),
                _ => (
                    "debug",
                    "protocol-core",
                    "zenpie_protocol::translate::anthropic_to_openai",
                    format!(
                        "req_wc_{i:02}: translated tool_use block with 18 nested schema properties and 128000 context cap without lossy downgrade"
                    ),
                ),
            };
            logs.push(LogEntry {
                ts: now_secs.saturating_sub(140 + i * 29),
                plugin: plugin.into(),
                level: level.into(),
                target: target.into(),
                message,
            });
        }
        Some(StorageStats {
            home_dir: "~/.zenpie".into(),
            source_bytes: 1_240_000_000,
            cache_bytes: 9_850_000_000,
            logs_bytes: 1_780_000_000,
            state_bytes: 340_000_000,
        })
    } else {
        Some(StorageStats {
            home_dir: "~/.zenpie".into(),
            source_bytes: 3_480_000,
            cache_bytes: 18_920_000,
            logs_bytes: 2_140_000,
            state_bytes: 420_000,
        })
    };
    let network_config = NetworkConfigDto::default();

    let sync_status = SyncStatus {
        enabled: true,
        git_available: true,
        git_version: Some("git version 2.47.1".into()),
        config: SyncConfigDto {
            enabled: true,
            remote_url: "git@github.com:demo/zenpie-sync.git".into(),
            branch: "main".into(),
            device_name: "MacBook-Pro".into(),
            sync_secrets: false,
            sync_peers_template: true,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: 15,
            proxy: "inherit".into(),
            ..SyncConfigDto::default()
        },
        last_synced_commit: Some("a4b8c2d9".into()),
        last_synced_at: Some(now_secs.saturating_sub(1_200)),
        last_remote_commit: Some("e7f1a09b".into()),
        local_ahead: vec!["config/AGENTS.md".into()],
        remote_ahead: vec!["gateway/router.json".into()],
        converged: Vec::new(),
        conflicts: if worst_case {
            vec![SyncConflictItem {
                path: "gateway/router.json".into(),
                base_hash: Some("1111aaaa".into()),
                local_hash: Some("2222bbbb".into()),
                remote_hash: Some("3333cccc".into()),
                local_preview: r#"{"default_route":"claude-opus-4-6"}"#.into(),
                remote_preview: r#"{"default_route":"claude-sonnet-4-6"}"#.into(),
            }]
        } else {
            Vec::new()
        },
        pending_install_plugins: Vec::new(),
        pending_sync_agents: Vec::new(),
    };
    let demo_sync_ssh_pubkey = Some(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDemoZenPieSyncKeyForOfflinePreviewOnly zenpie@MacBook-Pro"
            .into(),
    );
    let demo_sync_snapshot_json = serde_json::to_string_pretty(&serde_json::json!({
        "files": {
            "gateway/router.json": "{\"default_route\":\"claude-sonnet-4-6\"}",
            "config/AGENTS.md": "# ZenPie Global Rules\n"
        }
    }))
    .unwrap_or_default();

    let mut demo_drift_paths = BTreeMap::new();
    demo_drift_paths.insert("agent-claude".into(), "~/.claude/CLAUDE.md".into());
    demo_drift_paths.insert(
        "agent-opencode".into(),
        "~/.config/opencode/AGENTS.md".into(),
    );

    DemoExtraFixtures {
        detailed_models,
        provider_std_settings,
        demo_mcp_registry,
        demo_skills_search,
        demo_sample_skill_review,
        local_plugins,
        remote_catalog,
        sample_approval,
        demo_plugin_ui,
        peers,
        api_keys,
        admin_keys,
        zone_profiles,
        log_files,
        logs,
        storage,
        network_config,
        sync_status,
        demo_sync_ssh_pubkey,
        demo_sync_snapshot_json,
        demo_drift_paths,
    }
}
