//! Domain fixture builders for [`super::ShellView::with_preview_live`]:
//! providers/models, router/protocol/pipeline, telemetry/quotas/logs, and plugin catalog snapshots.

use std::collections::BTreeMap;

use zenpie_api::{
    InferenceModelItem, LogEntry, LogFileInfo, MiddlewareRuntimeStatus, ModelProviderOrigin,
    PipelineStatus, PoolKeyStatus, PoolStatus, ProtocolCapabilities, ProtocolConfig, ProtocolPair,
    ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderModelItem,
    ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
    RegistryEntryInfo, RegistrySlot, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
    SourceSyncInfo, StatusItem, StatusView,
};
use zenpie_decl::StatusTone;

use crate::federation::TraceRow;
use crate::plugins::{
    CatalogPluginRow, ExclusiveSlotRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost,
    RemoteCatalogSnapshot,
};

pub(super) const PREVIEW_NOW_SECS: u64 = 1_765_440_000;

pub(super) struct PreviewProviders {
    pub providers: Vec<ProviderDescriptorInfo>,
    pub capabilities: Vec<ProviderCapabilityInfo>,
    pub keypools: Vec<PoolStatus>,
    pub provider_models: ProviderModelsResponse,
    pub detailed_models: Vec<InferenceModelItem>,
    pub status_views: BTreeMap<String, StatusView>,
}

pub(super) struct PreviewTelemetry {
    pub traces: Vec<TraceRow>,
    pub quotas: ProviderQuotaResponse,
    pub logs: Vec<LogEntry>,
    pub log_files: Vec<LogFileInfo>,
    pub log_tail: String,
}

pub(super) fn s(v: &str) -> String {
    v.to_string()
}

pub(super) fn sv(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_string()).collect()
}

struct ProviderSeed {
    plugin_id: &'static str,
    provider_id: &'static str,
    label: &'static str,
    owner: &'static str,
    strategy: &'static str,
    key_id: u64,
    key_label: &'static str,
    masked: &'static str,
    protocols: &'static [&'static str],
    model_id: &'static str,
    model_name: &'static str,
    context: u64,
    output: u64,
    efforts: &'static [&'static str],
    default_effort: Option<&'static str>,
    translated: bool,
}

pub(super) fn preview_providers() -> PreviewProviders {
    let seeds = [
        ProviderSeed {
            plugin_id: "provider-anthropic",
            provider_id: "anthropic",
            label: "Anthropic",
            owner: "anthropic",
            strategy: "round_robin",
            key_id: 1,
            key_label: "主力密钥",
            masked: "sk-ant-••••8f2a",
            protocols: &["anthropic"],
            model_id: "claude-sonnet-4",
            model_name: "Claude Sonnet 4",
            context: 200_000,
            output: 16_384,
            efforts: &["low", "medium", "high"],
            default_effort: Some("medium"),
            translated: false,
        },
        ProviderSeed {
            plugin_id: "provider-openai",
            provider_id: "openai",
            label: "OpenAI",
            owner: "openai",
            strategy: "priority",
            key_id: 2,
            key_label: "OpenAI 主池",
            masked: "sk-proj-••••91cd",
            protocols: &["openai_responses", "openai_chat"],
            model_id: "gpt-5.3-codex",
            model_name: "GPT-5.3 Codex",
            context: 400_000,
            output: 32_768,
            efforts: &["medium", "high"],
            default_effort: Some("high"),
            translated: false,
        },
        ProviderSeed {
            plugin_id: "provider-xiaomi",
            provider_id: "xiaomi-mimo",
            label: "小米 MiMo",
            owner: "xiaomi",
            strategy: "round_robin",
            key_id: 3,
            key_label: "MiMo Token Plan",
            masked: "mimo-••••4b7e",
            protocols: &["openai_chat"],
            model_id: "mimo-v2-pro",
            model_name: "MiMo V2 Pro",
            context: 262_144,
            output: 16_384,
            efforts: &[],
            default_effort: None,
            translated: true,
        },
    ];

    let providers = seeds
        .iter()
        .map(|p| ProviderDescriptorInfo {
            plugin_id: s(p.plugin_id),
            plugin_name: s(p.label),
            provider_id: s(p.provider_id),
            name: s(p.label),
            auth: sv(&["api_key"]),
            quota_supported: Some(true),
            ..ProviderDescriptorInfo::default()
        })
        .collect();

    let capabilities = seeds
        .iter()
        .map(|p| ProviderCapabilityInfo {
            plugin_id: s(p.plugin_id),
            plugin_name: s(p.label),
            provider_id: s(p.provider_id),
            name: s(p.label),
            auth: sv(&["api_key"]),
            quota_supported: Some(true),
            protocols: sv(p.protocols),
            ..ProviderCapabilityInfo::default()
        })
        .collect();

    let keypools = seeds
        .iter()
        .map(|p| PoolStatus {
            plugin: s(p.plugin_id),
            pool: s(p.provider_id),
            strategy: s(p.strategy),
            keys: vec![PoolKeyStatus {
                id: p.key_id,
                label: s(p.key_label),
                masked: s(p.masked),
                health: s("healthy"),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        })
        .collect();

    let provider_models = ProviderModelsResponse {
        ttl_secs: 900,
        updated_at: PREVIEW_NOW_SECS - 120,
        routes_added: Vec::new(),
        providers: seeds
            .iter()
            .map(|p| ProviderModelsEntry {
                plugin_id: s(p.plugin_id),
                provider_id: s(p.provider_id),
                label: s(p.label),
                pool: s(p.provider_id),
                protocols: sv(p.protocols),
                fetched_at: PREVIEW_NOW_SECS - 120,
                models: vec![ProviderModelItem {
                    id: s(p.model_id),
                    name: s(p.model_name),
                    owned_by: Some(s(p.owner)),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(p.context),
                        output: Some(p.output),
                    }),
                    protocols: sv(p.protocols),
                    reasoning_efforts: sv(p.efforts),
                    default_reasoning_effort: p.default_effort.map(s),
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            })
            .collect(),
    };

    let detailed_models = seeds
        .iter()
        .map(|p| InferenceModelItem {
            id: s(p.model_id),
            owned_by: s(p.owner),
            protocols: sv(p.protocols),
            translated: p.translated,
            providers: vec![ModelProviderOrigin {
                plugin: s(p.plugin_id),
                provider: s(p.provider_id),
                label: s(p.label),
            }],
            reasoning_efforts: sv(p.efforts),
            default_reasoning_effort: p.default_effort.map(s),
            ..InferenceModelItem::default()
        })
        .collect();

    let mut status_views = BTreeMap::new();
    status_views.insert(
        s("provider-xiaomi"),
        StatusView {
            summary: Some(s("Token Plan + 按量计费已就绪")),
            tone: StatusTone::Ok,
            items: vec![
                StatusItem {
                    label: s("Token Plan 余量"),
                    value: s("68% (340M / 500M)"),
                    tone: StatusTone::Ok,
                    mono: true,
                },
                StatusItem {
                    label: s("按量计费余额"),
                    value: s("¥128.40"),
                    tone: StatusTone::Neutral,
                    mono: true,
                },
            ],
            notices: Vec::new(),
        },
    );

    PreviewProviders {
        providers,
        capabilities,
        keypools,
        provider_models,
        detailed_models,
        status_views,
    }
}

fn route_candidate(plugin: &str, provider: &str, model: &str) -> RouterCandidateDto {
    RouterCandidateDto {
        target: Some(s("provider")),
        plugin: Some(s(plugin)),
        provider: Some(s(provider)),
        pool: Some(s(provider)),
        model: s(model),
        ..RouterCandidateDto::default()
    }
}

pub(super) fn preview_router_and_protocol() -> (RouterConfigDto, ProtocolStatus, PipelineStatus) {
    let aliases = BTreeMap::from([
        (s("coding"), s("claude-sonnet-4")),
        (s("fast"), s("mimo-v2-pro")),
    ]);
    let router_config = RouterConfigDto {
        default_route: Some(s("claude-sonnet-4")),
        aliases,
        routes: vec![
            RouterRouteDto {
                name: s("coding"),
                strategy: s("failover"),
                allow_cross_zone_fallback: false,
                allow_protocol_translation: true,
                auto_discovered: false,
                candidates: vec![
                    route_candidate("provider-anthropic", "anthropic", "claude-sonnet-4"),
                    route_candidate("provider-openai", "openai", "gpt-5.3-codex"),
                ],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: s("claude-sonnet-4"),
                strategy: s("failover"),
                allow_protocol_translation: true,
                auto_discovered: true,
                candidates: vec![route_candidate(
                    "provider-anthropic",
                    "anthropic",
                    "claude-sonnet-4",
                )],
                ..RouterRouteDto::default()
            },
        ],
    };

    let protos = sv(&["openai_chat", "openai_responses", "anthropic", "gemini"]);
    let mut pairs = Vec::new();
    for from in &protos {
        for to in &protos {
            if from != to {
                pairs.push(ProtocolPair {
                    from: from.clone(),
                    to: to.clone(),
                    streaming: true,
                });
            }
        }
    }
    let protocol = ProtocolStatus {
        active_plugin: Some(s("builtin")),
        generation: Some(1),
        config: ProtocolConfig::default(),
        active_streams: 1,
        max_instances: 32,
        translations_ok: 42,
        translations_failed: 0,
        capabilities: Some(ProtocolCapabilities {
            schema_version: 1,
            protocols: protos,
            pairs,
            supports_strict: true,
            endpoints: Vec::new(),
            ..ProtocolCapabilities::default()
        }),
    };

    let pipeline = PipelineStatus {
        middlewares: vec![MiddlewareRuntimeStatus {
            plugin_id: s("middleware-redact"),
            active: true,
            enabled: true,
            requests_processed: 128,
            ..MiddlewareRuntimeStatus::default()
        }],
        observers: Vec::new(),
        ..PipelineStatus::default()
    };

    (router_config, protocol, pipeline)
}

pub(super) fn preview_telemetry() -> PreviewTelemetry {
    // Anchor sample traces to the current wall clock so preview renders live + 10s-retained
    // topology flows alongside accurate 24-hour overview metrics.
    let live_now_ms = zenpie_x::now_unix_ms();
    let traces = vec![
        TraceRow {
            request_id: s("req-preview-01"),
            started_at_ms: live_now_ms.saturating_sub(1_950),
            kind: s("inference"),
            agent: s("claude"),
            key_id: Some(s("key_claude_local")),
            target: s("claude-sonnet-4"),
            protocol: Some(s("anthropic")),
            actual_model: Some(s("claude-sonnet-4")),
            served_model: Some(s("claude-sonnet-4")),
            reasoning_effort: Some(s("medium")),
            provider: s("anthropic"),
            status: 200,
            total_ms: 840,
            ttft_ms: Some(210),
            input_tokens: Some(4_210),
            output_tokens: Some(680),
            ..TraceRow::default()
        },
        TraceRow {
            request_id: s("req-preview-02"),
            started_at_ms: live_now_ms.saturating_sub(5_800),
            kind: s("inference"),
            agent: s("codex"),
            key_id: Some(s("key_codex_local")),
            target: s("gpt-5.3-codex"),
            protocol: Some(s("openai_responses")),
            actual_model: Some(s("gpt-5.3-codex")),
            provider: s("openai"),
            status: 200,
            total_ms: 1_120,
            ttft_ms: Some(290),
            input_tokens: Some(8_120),
            output_tokens: Some(1_040),
            ..TraceRow::default()
        },
        TraceRow {
            request_id: s("req-preview-03"),
            started_at_ms: live_now_ms.saturating_sub(8_100),
            kind: s("inference"),
            agent: s("opencode"),
            target: s("mimo-v2-pro"),
            protocol: Some(s("anthropic")),
            upstream_protocol: Some(s("openai_chat")),
            translated: true,
            actual_model: Some(s("mimo-v2-pro")),
            provider: s("xiaomi-mimo"),
            status: 200,
            total_ms: 520,
            ttft_ms: Some(140),
            input_tokens: Some(2_300),
            output_tokens: Some(410),
            ..TraceRow::default()
        },
        TraceRow {
            request_id: s("req-preview-04"),
            started_at_ms: live_now_ms.saturating_sub(95_000),
            kind: s("mcp"),
            agent: s("claude"),
            target: s("context7/query-docs"),
            provider: s("mcp-hub"),
            status: 200,
            total_ms: 185,
            ..TraceRow::default()
        },
    ];

    let quota_specs = [
        (
            "provider-anthropic",
            "anthropic",
            "Anthropic",
            "Anthropic Pro",
            "%",
            "5 小时窗口",
            32.0,
            100.0,
            "2026-12-11T12:00:00Z",
            145,
        ),
        (
            "provider-xiaomi",
            "xiaomi-mimo",
            "小米 MiMo",
            "Token Plan",
            "M Tokens",
            "Token Plan 月度额度",
            160.0,
            500.0,
            "2027-01-01T00:00:00Z",
            180,
        ),
    ];
    let quotas = ProviderQuotaResponse {
        fetched_at: PREVIEW_NOW_SECS,
        entries: quota_specs
            .into_iter()
            .map(
                |(
                    plugin_id,
                    provider_id,
                    label,
                    plan_label,
                    unit,
                    win,
                    used,
                    limit,
                    resets_at,
                    latency_ms,
                )| ProviderQuotaEntry {
                    plugin_id: s(plugin_id),
                    provider_id: s(provider_id),
                    label: s(label),
                    quota_pool: None,
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(ProviderQuotaSnapshot {
                        label: Some(s(plan_label)),
                        unit: Some(s(unit)),
                        healthy: Some(true),
                        windows: vec![ProviderQuotaWindow {
                            name: s(win),
                            used: Some(used),
                            limit: Some(limit),
                            usage_percent: Some((used / limit) * 100.0),
                            resets_at: Some(s(resets_at)),
                            ..ProviderQuotaWindow::default()
                        }],
                        ..ProviderQuotaSnapshot::default()
                    }),
                    message: None,
                    latency_ms,
                },
            )
            .collect(),
    };

    let logs = [
        (
            45,
            "gateway",
            "info",
            "zenpie_gateway::server",
            "推理入口已监听 http://127.0.0.1:3625，协议互转引擎就绪",
        ),
        (
            12,
            "provider-anthropic",
            "info",
            "zenpie_gateway::router",
            "已路由 claude-sonnet-4 -> anthropic (TTFT 210ms)",
        ),
        (
            5,
            "middleware-redact",
            "warn",
            "zenpie_plugin::redact",
            "出站脱敏拦截 1 处 API 密钥占位符并在响应流中无损还原",
        ),
    ]
    .into_iter()
    .map(|(ago, plugin, level, target, message)| LogEntry {
        ts: PREVIEW_NOW_SECS - ago,
        plugin: s(plugin),
        level: s(level),
        target: s(target),
        message: s(message),
    })
    .collect();

    let log_files = vec![
        LogFileInfo {
            name: s("zenpie-gateway.2026-12-11.log"),
            path: s("~/.zenpie/logs/zenpie-gateway.2026-12-11.log"),
            size_bytes: 48_120,
            modified_at: PREVIEW_NOW_SECS,
        },
        LogFileInfo {
            name: s("zenpie-gui.2026-12-11.log"),
            path: s("~/.zenpie/logs/zenpie-gui.2026-12-11.log"),
            size_bytes: 12_400,
            modified_at: PREVIEW_NOW_SECS - 120,
        },
    ];

    let log_tail = s("\
2026-12-11T08:15:10Z INFO zenpie_gateway::server 本地推理服务已就绪 http://127.0.0.1:3625\n\
2026-12-11T08:15:42Z INFO zenpie_gateway::router 请求 req-preview-01 -> anthropic/claude-sonnet-4 200 OK (840ms)\n\
2026-12-11T08:15:55Z WARN zenpie_plugin::redact 脱敏替换 1 处敏感凭证，响应流还原校验通过\n");

    PreviewTelemetry {
        traces,
        quotas,
        logs,
        log_files,
        log_tail,
    }
}

pub(super) fn preview_plugins() -> (LocalPluginsSnapshot, RemoteCatalogSnapshot) {
    let installed = [
        (
            "router-core",
            "智能路由引擎",
            "1.2.0",
            "declarative",
            "router",
            PluginHost::Gateway,
            false,
        ),
        (
            "mcp-hub",
            "MCPs",
            "1.4.0",
            "wasm",
            "mcp",
            PluginHost::Gateway,
            false,
        ),
        (
            "skills-hub",
            "本地技能库",
            "1.1.0",
            "declarative",
            "skills",
            PluginHost::Local,
            false,
        ),
        (
            "middleware-redact",
            "敏感信息自动脱敏",
            "1.0.5",
            "wasm",
            "middleware",
            PluginHost::Gateway,
            true,
        ),
        (
            "provider-anthropic",
            "Anthropic",
            "1.3.2",
            "declarative",
            "provider",
            PluginHost::Gateway,
            false,
        ),
        (
            "provider-xiaomi",
            "小米 MiMo",
            "1.1.0",
            "wasm",
            "provider",
            PluginHost::Gateway,
            false,
        ),
    ]
    .into_iter()
    .map(
        |(id, name, version, kind, slot, host, can_rollback)| InstalledPluginRow {
            id: s(id),
            name: s(name),
            version: s(version),
            kind: s(kind),
            slots: sv(&[slot]),
            host,
            source: s("official"),
            enabled: true,
            active: true,
            state_label: s("运行中"),
            sha256: None,
            update: None,
            can_rollback,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: serde_json::Value::Null,
        },
    )
    .collect();

    let exclusive_slots = [
        ("router", PluginHost::Gateway, "router-core"),
        ("protocol", PluginHost::Gateway, "builtin"),
        ("mcp", PluginHost::Gateway, "mcp-hub"),
        ("skills", PluginHost::Local, "skills-hub"),
    ]
    .into_iter()
    .map(|(slot, host, active)| ExclusiveSlotRow {
        slot: s(slot),
        host,
        active_id: Some(s(active)),
        candidates: sv(&[active]),
    })
    .collect();

    let descriptions = BTreeMap::from([
        (
            s("middleware-redact"),
            s("请求出站前自动将密钥、邮箱与私网地址替换为占位符，并在响应流中无损还原。"),
        ),
        (
            s("mcp-hub"),
            s("统一接入远程 Streamable HTTP MCPs 与内置联网搜索工具。"),
        ),
        (
            s("skills-hub"),
            s("统一管理本机与远端 AI 技能包并按需分发至各编程工具。"),
        ),
    ]);

    let local = LocalPluginsSnapshot {
        installed,
        exclusive_slots,
        update_count: 0,
        diagnostics: BTreeMap::new(),
        descriptions,
        icons: BTreeMap::new(),
    };

    let catalog = RemoteCatalogSnapshot {
        catalog: vec![CatalogPluginRow {
            source_id: s("official"),
            entry: RegistryEntryInfo {
                id: s("provider-gemini"),
                name: s("Google Gemini"),
                description: s("接入 Gemini 2.5 Pro / Flash 官方接口与免费层配额查询。"),
                slots: vec![RegistrySlot {
                    slot: s("provider"),
                    cardinality: s("multi"),
                }],
                version: s("1.2.0"),
                ..RegistryEntryInfo::default()
            },
            host: PluginHost::Gateway,
            installed: false,
            new_in_registry: true,
            incompatible: None,
        }],
        new_count: 1,
        last_synced_at: Some(PREVIEW_NOW_SECS - 300),
        stale: false,
        sources: vec![SourceSyncInfo {
            source: s("official"),
            outcome: s("cached"),
            fetched_at: Some(PREVIEW_NOW_SECS - 300),
            revision: Some(42),
            stale: false,
            rate_limit_until: None,
            error: None,
        }],
        icons: BTreeMap::new(),
    };

    (local, catalog)
}
