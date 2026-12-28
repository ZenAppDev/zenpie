use std::collections::BTreeMap;

use zenpie_api::{
    BudgetRuleStatusDto, BudgetStatusDto, InferenceModelItem, LogEntry, LogFileInfo,
    MiddlewareRuntimeStatus, ModelProviderOrigin, PipelineStatus, PluginUpdateStatus,
    PoolKeyStatus, PoolStatus, ProtocolCapabilities, ProtocolConfig, ProtocolPair, ProtocolStatus,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse, ProviderQuotaEntry, ProviderQuotaResponse,
    ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow, RegistryEntryInfo,
    RegistrySlot, RouterCandidateDto, RouterConfigDto, RouterRouteDto, SourceSyncInfo, StatusItem,
    StatusView, UsageBucketDto, UsageSummaryDto, UsageTimePointDto,
};
use zenpie_decl::StatusTone;

use crate::federation::TraceRow;
use crate::plugins::{
    CatalogPluginRow, ExclusiveSlotRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost,
    RemoteCatalogSnapshot,
};

const NOW: u64 = 1_765_440_000;

pub struct PreviewProviders {
    pub providers: Vec<ProviderDescriptorInfo>,
    pub capabilities: Vec<ProviderCapabilityInfo>,
    pub keypools: Vec<PoolStatus>,
    pub provider_models: ProviderModelsResponse,
    pub detailed_models: Vec<InferenceModelItem>,
    pub status_views: BTreeMap<String, StatusView>,
}

pub struct PreviewTelemetry {
    pub traces: Vec<TraceRow>,
    pub quotas: ProviderQuotaResponse,
    pub usage_summary: UsageSummaryDto,
    pub budget: BudgetStatusDto,
    pub logs: Vec<LogEntry>,
    pub log_files: Vec<LogFileInfo>,
    pub log_tail: String,
}

pub fn s(v: &str) -> String {
    v.to_string()
}

pub fn sv(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_string()).collect()
}

fn bmap(
    key: &str,
    lbl: &str,
    reqs: u64,
    inp: u64,
    out: u64,
    usd: f64,
) -> BTreeMap<String, UsageBucketDto> {
    BTreeMap::from([(
        s(key),
        UsageBucketDto {
            label: (!lbl.is_empty()).then(|| s(lbl)),
            requests: reqs,
            input_tokens: inp,
            output_tokens: out,
            latency_ms_sum: reqs.saturating_mul(1_120),
            billed_cost_usd: usd,
            list_cost_usd: usd * 1.8,
            estimated_cost_usd: usd,
            ..Default::default()
        },
    )])
}

pub fn preview_providers() -> PreviewProviders {
    let (pid, id, lbl, mid, mname) = (
        "provider-anthropic",
        "anthropic",
        "Anthropic",
        "claude-sonnet-4",
        "Claude Sonnet 4",
    );
    let protos = sv(&["anthropic"]);
    let efforts = sv(&["low", "medium", "high"]);
    PreviewProviders {
        providers: vec![ProviderDescriptorInfo {
            plugin_id: s(pid),
            plugin_name: s(lbl),
            provider_id: s(id),
            name: s(lbl),
            auth: sv(&["api_key"]),
            quota_supported: Some(true),
            ..Default::default()
        }],
        capabilities: vec![ProviderCapabilityInfo {
            plugin_id: s(pid),
            plugin_name: s(lbl),
            provider_id: s(id),
            name: s(lbl),
            auth: sv(&["api_key"]),
            quota_supported: Some(true),
            protocols: protos.clone(),
            ..Default::default()
        }],
        keypools: vec![PoolStatus {
            plugin: s(pid),
            pool: s(id),
            strategy: s("round_robin"),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: s("主力密钥"),
                masked: s("sk-ant-••••8f2a"),
                health: s("healthy"),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        }],
        provider_models: ProviderModelsResponse {
            ttl_secs: 900,
            updated_at: NOW - 120,
            routes_added: vec![],
            providers: vec![ProviderModelsEntry {
                plugin_id: s(pid),
                provider_id: s(id),
                label: s(lbl),
                pool: s(id),
                protocols: protos.clone(),
                fetched_at: NOW - 120,
                models: vec![ProviderModelItem {
                    id: s(mid),
                    name: s(mname),
                    owned_by: Some(s(id)),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(200_000),
                        output: Some(16_384),
                    }),
                    protocols: protos.clone(),
                    reasoning_efforts: efforts.clone(),
                    default_reasoning_effort: Some(s("medium")),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        },
        detailed_models: vec![InferenceModelItem {
            id: s(mid),
            owned_by: s(id),
            protocols: protos,
            translated: false,
            providers: vec![ModelProviderOrigin {
                plugin: s(pid),
                provider: s(id),
                label: s(lbl),
            }],
            reasoning_efforts: efforts,
            default_reasoning_effort: Some(s("medium")),
            ..Default::default()
        }],
        status_views: BTreeMap::from([(
            s(pid),
            StatusView {
                summary: Some(s("已就绪")),
                tone: StatusTone::Ok,
                items: vec![StatusItem {
                    label: s("额度"),
                    value: s("68%"),
                    tone: StatusTone::Ok,
                    mono: true,
                }],
                notices: vec![],
            },
        )]),
    }
}

pub fn preview_router_and_protocol() -> (RouterConfigDto, ProtocolStatus, PipelineStatus) {
    let protos = sv(&["openai_chat", "anthropic"]);
    let router = RouterConfigDto {
        default_route: Some(s("anthropic/claude-sonnet-4")),
        aliases: BTreeMap::from([(s("coding"), s("claude-sonnet-4"))]),
        routes: vec![RouterRouteDto {
            name: s("coding"),
            strategy: s("failover"),
            allow_protocol_translation: true,
            auto_discovered: false,
            candidates: vec![RouterCandidateDto {
                target: Some(s("provider")),
                plugin: Some(s("provider-anthropic")),
                provider: Some(s("anthropic")),
                pool: Some(s("anthropic")),
                model: s("claude-sonnet-4"),
                ..Default::default()
            }],
            ..Default::default()
        }],
        disabled_direct_models: Default::default(),
        auto_group_models: false,
    };
    let proto = ProtocolStatus {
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
            pairs: vec![ProtocolPair {
                from: s("openai_chat"),
                to: s("anthropic"),
                streaming: true,
            }],
            supports_strict: true,
            endpoints: vec![],
            ..Default::default()
        }),
    };
    let pipe = PipelineStatus {
        middlewares: vec![MiddlewareRuntimeStatus {
            plugin_id: s("middleware-redact"),
            active: true,
            enabled: true,
            requests_processed: 128,
            ..Default::default()
        }],
        observers: vec![],
        ..Default::default()
    };
    (router, proto, pipe)
}

pub fn preview_telemetry() -> PreviewTelemetry {
    let now_ms = zenpie_x::now_unix_ms();
    let traces = vec![
        TraceRow {
            request_id: s("req-preview-01"),
            started_at_ms: now_ms.saturating_sub(1_950),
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
            output_tokens: Some(700),
            billed_cost_micros: 18_420,
            list_cost_micros: 29_210,
            ..Default::default()
        },
        TraceRow {
            request_id: s("req-preview-02"),
            started_at_ms: now_ms.saturating_sub(95_000),
            kind: s("mcp"),
            agent: s("claude"),
            target: s("context7/query-docs"),
            provider: s("mcp-hub"),
            status: 200,
            total_ms: 185,
            ..Default::default()
        },
    ];
    let quotas = ProviderQuotaResponse {
        fetched_at: zenpie_x::now_unix_secs(),
        entries: vec![ProviderQuotaEntry {
            plugin_id: s("provider-anthropic"),
            provider_id: s("anthropic"),
            label: s("Anthropic"),
            quota_pool: None,
            status: ProviderQuotaStatus::Ok,
            message: None,
            latency_ms: 150,
            fetched_at: zenpie_x::now_unix_secs(),
            quota: Some(ProviderQuotaSnapshot {
                label: Some(s("Anthropic Pro")),
                unit: Some(s("%")),
                healthy: Some(true),
                windows: vec![ProviderQuotaWindow {
                    name: s("5h 窗口"),
                    used: Some(32.0),
                    limit: Some(100.0),
                    usage_percent: Some(32.0),
                    resets_at: Some(s("2026-12-31T00:00:00Z")),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        }],
    };
    let usage_summary = UsageSummaryDto {
        available: true,
        plugin_id: Some(s("observer-usage")),
        schema_version: 2,
        range: s("today"),
        requests: 148,
        today_requests: 148,
        inference_requests: 134,
        mcp_requests: 14,
        tool_call_requests: 64,
        error_requests: 3,
        has_token_data: true,
        has_cache_data: true,
        input_tokens: 1_840_000,
        output_tokens: 196_000,
        reasoning_tokens: 68_400,
        cache_read_tokens: 1_324_800,
        cache_write_tokens: 184_000,
        total_tokens: 2_036_000,
        cache_hit_rate_pct: Some(72.0),
        cache_hit_ratio: Some(0.72),
        avg_ttft_ms: Some(240),
        avg_thinking_ms: Some(180),
        p50_ttft_ms: Some(195),
        avg_latency_ms: Some(1_180),
        p95_latency_ms: Some(3_420),
        output_tps: Some(64.5),
        avg_tokens_per_sec: Some(64.5),
        billed_cost_usd: 3.42,
        list_cost_usd: 6.18,
        cache_saved_usd: 2.84,
        estimated_cost_usd: 3.42,
        lifetime_requests: 4_820,
        lifetime_cost_usd: 48.60,
        lifetime_billed_cost_usd: 48.60,
        lifetime_list_cost_usd: 92.40,
        timeseries: vec![UsageTimePointDto {
            bucket_start_ms: now_ms.saturating_sub(3_600_000),
            bucket_secs: 3600,
            requests: 28,
            error_requests: 1,
            input_tokens: 336_000,
            output_tokens: 36_400,
            cache_read_tokens: 241_920,
            cache_write_tokens: 33_600,
            reasoning_tokens: 12_000,
            billed_cost_usd: 0.64,
            list_cost_usd: 1.18,
            unpriced_requests: 0,
        }],
        by_purpose: bmap("chat", "", 134, 1_840_000, 196_000, 3.42),
        by_billing_mode: bmap("payg", "", 148, 1_840_000, 196_000, 3.42),
        by_agent: bmap("claude", "Claude Code", 148, 1_840_000, 196_000, 3.42),
        by_provider: bmap("anthropic", "Anthropic", 134, 1_840_000, 196_000, 3.42),
        by_model: bmap(
            "claude-sonnet-4",
            "Claude Sonnet 4",
            134,
            1_840_000,
            196_000,
            3.42,
        ),
        by_route: bmap("coding", "", 134, 1_840_000, 196_000, 3.42),
        by_key: bmap(
            "key_claude_local",
            "Claude Code 本地调用",
            148,
            1_840_000,
            196_000,
            3.42,
        ),
        by_context_part: bmap("chat", "", 126, 860_000, 0, 0.0),
        by_tool: bmap("read_file", "", 38, 0, 0, 0.0),
        ..Default::default()
    };
    let budget = BudgetStatusDto {
        available: true,
        plugin_id: Some(s("observer-budget")),
        capability: s("budget"),
        today_spent_usd: 3.42,
        month_spent_usd: 48.60,
        daily_limit_usd: Some(10.0),
        monthly_limit_usd: Some(150.0),
        alert_level: s("ok"),
        rules: vec![BudgetRuleStatusDto {
            scope: s("global"),
            target: None,
            period: s("daily"),
            spent_usd: 3.42,
            limit_usd: 10.0,
            usage_percent: 34.2,
            alert_level: s("ok"),
        }],
        updated_at_ms: now_ms,
        ..Default::default()
    };
    PreviewTelemetry {
        traces,
        quotas,
        usage_summary,
        budget,
        logs: vec![LogEntry {
            ts: NOW - 45,
            plugin: s("gateway"),
            level: s("info"),
            target: s("zenpie_gateway::server"),
            message: s("推理入口已监听 http://127.0.0.1:3625"),
        }],
        log_files: vec![LogFileInfo {
            name: s("zenpie-2026-12-11.jsonl"),
            path: s("~/.zenpie/logs/zenpie-2026-12-11.jsonl"),
            size_bytes: 48_120,
            modified_at: NOW,
        }],
        log_tail: s("2026-12-11T08:15:10Z INFO gateway 本地推理服务已就绪\n"),
    }
}

pub fn preview_plugins() -> (LocalPluginsSnapshot, RemoteCatalogSnapshot) {
    let (gw, loc) = (PluginHost::Gateway, PluginHost::Local);
    let mk = |id: &str, name: &str, slot: &str, host: PluginHost| InstalledPluginRow {
        id: s(id),
        name: s(name),
        version: s("1.0.0"),
        kind: s("wasm"),
        slots: sv(&[slot]),
        host,
        source: s("official"),
        enabled: true,
        active: true,
        state_label: s("运行中"),
        sha256: None,
        update: (id == "middleware-redact").then(|| PluginUpdateStatus::UpdateAvailable {
            id: s(id),
            installed: s("1.0.0"),
            latest: s("1.0.1"),
            summary: Some(s("增强脱敏精度")),
            changelog_url: None,
        }),
        can_rollback: id == "middleware-redact",
        pinned: false,
        pending_reasons: vec![],
        capabilities: serde_json::Value::Null,
    };
    let ago = zenpie_x::now_unix_secs().saturating_sub(300);
    (
        LocalPluginsSnapshot {
            installed: vec![
                mk("router-core", "智能路由引擎", "router", gw),
                mk("mcp-hub", "MCPs", "mcp", gw),
                mk("skills-hub", "本地技能库", "skills", loc),
                mk("middleware-redact", "敏感信息自动脱敏", "middleware", gw),
                mk("provider-anthropic", "Anthropic", "provider", gw),
            ],
            exclusive_slots: vec![
                ExclusiveSlotRow {
                    slot: s("router"),
                    host: gw,
                    active_id: Some(s("router-core")),
                    candidates: sv(&["router-core"]),
                },
                ExclusiveSlotRow {
                    slot: s("mcp"),
                    host: gw,
                    active_id: Some(s("mcp-hub")),
                    candidates: sv(&["mcp-hub"]),
                },
            ],
            update_count: 1,
            diagnostics: BTreeMap::new(),
            icons: BTreeMap::new(),
            descriptions: BTreeMap::from([(
                s("middleware-redact"),
                s("请求前自动脱敏密钥，回复时还原。"),
            )]),
        },
        RemoteCatalogSnapshot {
            catalog: vec![CatalogPluginRow {
                source_id: s("official"),
                host: gw,
                installed: false,
                new_in_registry: true,
                incompatible: None,
                entry: RegistryEntryInfo {
                    id: s("provider-gemini"),
                    name: s("Google Gemini"),
                    description: s("接入 Gemini 2.5 接口与配额查询。"),
                    slots: vec![RegistrySlot {
                        slot: s("provider"),
                        cardinality: s("multi"),
                    }],
                    version: s("1.2.0"),
                    ..Default::default()
                },
            }],
            new_count: 1,
            last_synced_at: Some(ago),
            stale: false,
            icons: BTreeMap::new(),
            sources: vec![SourceSyncInfo {
                source: s("official"),
                outcome: s("cached"),
                fetched_at: Some(ago),
                revision: Some(42),
                stale: false,
                rate_limit_until: None,
                error: None,
            }],
        },
    )
}
