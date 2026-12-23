use crate::federation::TraceRow;
use crate::plugins::{
    CatalogPluginRow, ExclusiveSlotRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost,
    RemoteCatalogSnapshot,
};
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

pub const PREVIEW_NOW_SECS: u64 = 1_765_440_000;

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

pub struct ProviderSeed {
    pub plugin_id: &'static str,
    pub provider_id: &'static str,
    pub label: &'static str,
    pub owner: &'static str,
    pub strategy: &'static str,
    pub key_id: u64,
    pub key_label: &'static str,
    pub masked: &'static str,
    pub protocols: &'static [&'static str],
    pub model_id: &'static str,
    pub model_name: &'static str,
    pub context: u64,
    pub output: u64,
    pub efforts: &'static [&'static str],
    pub default_effort: Option<&'static str>,
    pub translated: bool,
}

pub fn preview_providers() -> PreviewProviders {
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

pub fn route_candidate(plugin: &str, provider: &str, model: &str) -> RouterCandidateDto {
    RouterCandidateDto {
        target: Some(s("provider")),
        plugin: Some(s(plugin)),
        provider: Some(s(provider)),
        pool: Some(s(provider)),
        model: s(model),
        ..RouterCandidateDto::default()
    }
}

pub fn preview_router_and_protocol() -> (RouterConfigDto, ProtocolStatus, PipelineStatus) {
    let aliases = BTreeMap::from([
        (s("coding"), s("claude-sonnet-4")),
        (s("fast"), s("mimo-v2-pro")),
    ]);
    let router_config = RouterConfigDto {
        default_route: Some(s("anthropic/claude-sonnet-4")),
        aliases,
        routes: vec![RouterRouteDto {
            name: s("coding"),
            strategy: s("failover"),
            allow_protocol_translation: true,
            auto_discovered: false,
            candidates: vec![
                route_candidate("provider-anthropic", "anthropic", "claude-sonnet-4"),
                route_candidate("provider-openai", "openai", "gpt-5.3-codex"),
            ],
            ..RouterRouteDto::default()
        }],
        disabled_direct_models: Default::default(),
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

pub fn preview_telemetry() -> PreviewTelemetry {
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
            billed_cost_micros: 18_420,
            list_cost_micros: 29_210,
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
            billed_cost_micros: 0,
            list_cost_micros: 12_860,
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
            cost_unpriced: true,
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
        fetched_at: zenpie_x::now_unix_secs(),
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
            "发出请求前自动将 1 处 API 密钥替换为占位符，并在回复时还原",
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
            name: s("zenpie-2026-12-11.jsonl"),
            path: s("~/.zenpie/logs/zenpie-2026-12-11.jsonl"),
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

    let usage_summary = preview_usage_summary(live_now_ms);
    let budget = preview_budget_status(live_now_ms);

    PreviewTelemetry {
        traces,
        quotas,
        usage_summary,
        budget,
        logs,
        log_files,
        log_tail,
    }
}

fn bucket(
    label: Option<&str>,
    requests: u64,
    input_tokens: u64,
    output_tokens: u64,
    billed_cost_usd: f64,
    list_cost_usd: f64,
    avg_latency_ms: u64,
) -> UsageBucketDto {
    UsageBucketDto {
        label: label.map(s),
        requests,
        input_tokens,
        output_tokens,
        latency_ms_sum: requests.saturating_mul(avg_latency_ms),
        billed_cost_usd,
        list_cost_usd,
        estimated_cost_usd: billed_cost_usd,
        ..UsageBucketDto::default()
    }
}

pub fn preview_usage_summary(now_ms: u64) -> UsageSummaryDto {
    let hour_ms = 3_600_000u64;
    let base_ms = now_ms.saturating_sub(11 * hour_ms);
    let series_specs: [(u64, u64, u64, u64, f64, f64); 12] = [
        (6, 0, 74_000, 9_200, 0.14, 0.24),
        (9, 0, 112_000, 14_500, 0.21, 0.36),
        (14, 1, 186_000, 21_400, 0.34, 0.62),
        (11, 0, 148_000, 16_800, 0.28, 0.49),
        (18, 0, 242_000, 26_100, 0.46, 0.84),
        (15, 1, 198_000, 20_400, 0.37, 0.68),
        (12, 0, 154_000, 16_200, 0.29, 0.51),
        (16, 0, 210_000, 22_000, 0.39, 0.72),
        (10, 0, 128_000, 13_400, 0.24, 0.43),
        (13, 1, 162_000, 15_800, 0.30, 0.55),
        (11, 0, 118_000, 11_200, 0.21, 0.39),
        (13, 0, 108_000, 9_000, 0.19, 0.35),
    ];
    let timeseries = series_specs
        .into_iter()
        .enumerate()
        .map(
            |(idx, (reqs, errs, inp, out, billed, list))| UsageTimePointDto {
                bucket_start_ms: base_ms + (idx as u64) * hour_ms,
                bucket_secs: 3600,
                requests: reqs,
                error_requests: errs,
                input_tokens: inp,
                output_tokens: out,
                cache_read_tokens: (inp * 72) / 100,
                cache_write_tokens: (inp * 10) / 100,
                reasoning_tokens: (out * 34) / 100,
                billed_cost_usd: billed,
                list_cost_usd: list,
                unpriced_requests: if idx == 3 { 2 } else { 0 },
            },
        )
        .collect();

    let by_purpose = BTreeMap::from([
        (
            s("chat"),
            bucket(None, 46, 620_000, 74_000, 1.18, 2.15, 1_120),
        ),
        (
            s("tool_use"),
            bucket(None, 42, 540_000, 58_000, 1.04, 1.88, 1_340),
        ),
        (
            s("subagent"),
            bucket(None, 18, 290_000, 31_000, 0.54, 0.96, 1_620),
        ),
        (
            s("compaction"),
            bucket(None, 8, 184_000, 12_000, 0.26, 0.48, 2_180),
        ),
        (
            s("web_search"),
            bucket(None, 10, 112_000, 11_000, 0.22, 0.38, 1_450),
        ),
        (
            s("agent_summary"),
            bucket(None, 6, 62_000, 6_400, 0.11, 0.20, 720),
        ),
        (s("mcp_tool"), bucket(None, 14, 0, 0, 0.0, 0.0, 185)),
        (
            s("title_gen"),
            bucket(None, 4, 32_000, 3_600, 0.07, 0.13, 410),
        ),
    ]);

    let by_billing_mode = BTreeMap::from([
        (
            s("payg"),
            bucket(None, 82, 1_040_000, 114_000, 3.42, 3.42, 1_240),
        ),
        (
            s("subscription"),
            bucket(None, 52, 680_000, 70_000, 0.0, 2.76, 1_090),
        ),
        (s("local"), bucket(None, 14, 120_000, 12_000, 0.0, 0.0, 620)),
    ]);

    let by_agent = BTreeMap::from([
        (
            s("claude"),
            bucket(Some("Claude Code"), 64, 880_000, 96_000, 1.72, 3.04, 1_210),
        ),
        (
            s("codex"),
            bucket(Some("Codex"), 44, 590_000, 64_000, 1.16, 2.02, 1_360),
        ),
        (
            s("opencode"),
            bucket(Some("OpenCode"), 26, 370_000, 36_000, 0.54, 1.12, 920),
        ),
        (
            s("agy"),
            bucket(Some("Antigravity CLI"), 14, 0, 0, 0.0, 0.0, 185),
        ),
    ]);

    let by_provider = BTreeMap::from([
        (
            s("anthropic"),
            bucket(Some("Anthropic"), 68, 920_000, 102_000, 1.94, 3.48, 1_190),
        ),
        (
            s("openai"),
            bucket(Some("OpenAI"), 42, 580_000, 62_000, 1.12, 1.92, 1_380),
        ),
        (
            s("xiaomi-mimo"),
            bucket(Some("小米 MiMo"), 24, 340_000, 32_000, 0.36, 0.78, 760),
        ),
        (
            s("mcp-hub"),
            bucket(Some("MCP Hub"), 14, 0, 0, 0.0, 0.0, 185),
        ),
    ]);

    let by_model = BTreeMap::from([
        (
            s("claude-sonnet-4"),
            bucket(
                Some("Claude Sonnet 4"),
                68,
                920_000,
                102_000,
                1.94,
                3.48,
                1_190,
            ),
        ),
        (
            s("gpt-5.3-codex"),
            bucket(
                Some("GPT-5.3 Codex"),
                42,
                580_000,
                62_000,
                1.12,
                1.92,
                1_380,
            ),
        ),
        (
            s("mimo-v2-pro"),
            bucket(Some("MiMo V2 Pro"), 24, 340_000, 32_000, 0.36, 0.78, 760),
        ),
    ]);

    let by_route = BTreeMap::from([
        (
            s("coding"),
            bucket(None, 86, 1_240_000, 134_000, 2.48, 4.46, 1_260),
        ),
        (
            s("fast"),
            bucket(None, 48, 600_000, 62_000, 0.94, 1.72, 810),
        ),
    ]);

    let by_key = BTreeMap::from([
        (
            s("key_claude_local"),
            bucket(
                Some("Claude Code 本地调用"),
                78,
                1_060_000,
                114_000,
                2.04,
                3.68,
                1_180,
            ),
        ),
        (
            s("key_codex_local"),
            bucket(
                Some("Codex CLI 本地调用"),
                56,
                780_000,
                82_000,
                1.38,
                2.50,
                1_240,
            ),
        ),
    ]);

    let by_context_part = BTreeMap::from([
        (s("chat"), bucket(None, 126, 860_000, 0, 0.0, 0.0, 0)),
        (s("tools"), bucket(None, 126, 440_000, 0, 0.0, 0.0, 0)),
        (s("system"), bucket(None, 126, 310_000, 0, 0.0, 0.0, 0)),
        (s("memory"), bucket(None, 94, 142_000, 0, 0.0, 0.0, 0)),
        (s("tool_results"), bucket(None, 64, 88_000, 0, 0.0, 0.0, 0)),
    ]);

    let by_tool = BTreeMap::from([
        (s("read_file"), bucket(None, 38, 0, 0, 0.0, 0.0, 210)),
        (
            s("context7/query-docs"),
            bucket(None, 14, 0, 0, 0.0, 0.0, 185),
        ),
        (s("web_search"), bucket(None, 10, 0, 0, 0.0, 0.0, 1_450)),
    ]);

    UsageSummaryDto {
        available: true,
        reason: None,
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
        cache_write_1h_tokens: 42_000,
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
        unpriced_requests: 2,
        lifetime_requests: 4_820,
        lifetime_cost_usd: 48.60,
        lifetime_billed_cost_usd: 48.60,
        lifetime_list_cost_usd: 92.40,
        timeseries,
        by_purpose,
        by_billing_mode,
        by_agent,
        by_provider,
        by_model,
        by_route,
        by_key,
        by_tool,
        by_context_part,
    }
}

pub fn preview_budget_status(now_ms: u64) -> BudgetStatusDto {
    BudgetStatusDto {
        available: true,
        reason: None,
        plugin_id: Some(s("observer-budget")),
        capability: s("budget"),
        include_subscription_list_cost: false,
        today_spent_usd: 3.42,
        month_spent_usd: 48.60,
        daily_limit_usd: Some(10.0),
        monthly_limit_usd: Some(150.0),
        alert_level: s("ok"),
        rules: vec![
            BudgetRuleStatusDto {
                scope: s("global"),
                target: None,
                period: s("daily"),
                spent_usd: 3.42,
                limit_usd: 10.0,
                usage_percent: 34.2,
                alert_level: s("ok"),
            },
            BudgetRuleStatusDto {
                scope: s("global"),
                target: None,
                period: s("monthly"),
                spent_usd: 48.60,
                limit_usd: 150.0,
                usage_percent: 32.4,
                alert_level: s("ok"),
            },
        ],
        updated_at_ms: now_ms,
    }
}

pub fn preview_plugins() -> (LocalPluginsSnapshot, RemoteCatalogSnapshot) {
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
            update: (id == "middleware-redact").then(|| PluginUpdateStatus::UpdateAvailable {
                id: s(id),
                installed: s(version),
                latest: s("1.0.6"),
                summary: Some(s("增强 JSON 工具参数脱敏精度与流式还原稳定性")),
                changelog_url: None,
            }),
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
            s("发送请求前自动将密钥、邮箱与内网地址替换为占位符，并在回复时还原。"),
        ),
        (
            s("mcp-hub"),
            s("统一接入远程 Streamable HTTP MCPs 与内置联网搜索工具。"),
        ),
        (
            s("skills-hub"),
            s("统一管理本机与远端 AI 技能包并按需分发至各 AI 工具。"),
        ),
    ]);

    let local = LocalPluginsSnapshot {
        installed,
        exclusive_slots,
        update_count: 1,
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
        last_synced_at: Some(zenpie_x::now_unix_secs().saturating_sub(300)),
        stale: false,
        sources: vec![SourceSyncInfo {
            source: s("official"),
            outcome: s("cached"),
            fetched_at: Some(zenpie_x::now_unix_secs().saturating_sub(300)),
            revision: Some(42),
            stale: false,
            rate_limit_until: None,
            error: None,
        }],
        icons: BTreeMap::new(),
    };

    (local, catalog)
}
