//! Unit and CPUI offscreen visual tests for `ui/usage` (`用量与额度`, `请求记录`, `运行日志`,
//! Trace drawer, quota formatting, telemetry summary, and structured log parsing).

use cpui::{Context, Offscreen, Theme};
use zenpie_api::{
    LogEntry, LogFileInfo, ObserverCircuitState, ObserverRuntimeStatus, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
    TraceHop, TraceToolCall,
};

use super::log_parser::{ParsedLogLevel, parse_and_filter_log_tail};
use super::mismatch::{trace_model_mismatch, trace_route_alias};
use super::requests::{
    format_effort_label, format_tool_calls_badge, format_trace_agent, format_trace_protocol,
    format_trace_target_label, is_mcp_noise_trace, trace_cache_hit_pct, trace_has_tool_call,
};
use super::trace_drawer::{format_drawer_reasoning_effort, format_translation_warning};
use super::*;
use crate::federation::TraceRow;
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

#[core::prelude::v1::test]
fn quota_helpers_hide_unsupported_and_unconfigured_and_format_windows() {
    let resp = ProviderQuotaResponse {
        fetched_at: 1_700_000_000,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux".into(),
                label: "ZenMux".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    display: Some("$12.3456".into()),
                    unit: Some("Flows".into()),
                    windows: vec![
                        ProviderQuotaWindow {
                            name: "5 小时".into(),
                            used: Some(300.0),
                            limit: Some(1000.0),
                            usage_percent: Some(30.0),
                            resets_at: Some("2026-12-09T12:00:00Z".into()),
                            remaining_resets: Some(2),
                            ..Default::default()
                        },
                        ProviderQuotaWindow {
                            name: "月度上限".into(),
                            used: None,
                            limit: Some(20000.0),
                            usage_percent: None,
                            resets_at: None,
                            remaining_resets: None,
                            ..Default::default()
                        },
                        ProviderQuotaWindow {
                            name: "Video · 24 hours".into(),
                            used: Some(10.0),
                            limit: Some(10.0),
                            usage_percent: Some(100.0),
                            unit: Some("videos".into()),
                            aside: true,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-global".into(),
                label: "MiniMax Global".into(),
                status: ProviderQuotaStatus::Unconfigured,
                ..Default::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                status: ProviderQuotaStatus::Unsupported,
                ..Default::default()
            },
        ],
    };
    let visible = visible_quota_entries(&resp);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].plugin_id, "provider-zenmux");

    let snap = visible[0].quota.as_ref().expect("snapshot");
    assert_eq!(format_quota_balance(snap).as_deref(), Some("$12.3456"));
    assert_eq!(quota_window_ratio(&snap.windows[0]), Some(0.3));
    assert_eq!(quota_window_ratio(&snap.windows[1]), None);
    assert_eq!(
        format_quota_window_detail(&snap.windows[0], snap.unit.as_deref()),
        "300 / 1000 Flows · 30%"
    );
    assert_eq!(
        format_quota_remaining(&snap.windows[0], snap.unit.as_deref()).as_deref(),
        Some("剩余 700 Flows")
    );
    assert_eq!(
        format_quota_window_detail(&snap.windows[1], snap.unit.as_deref()),
        "上限 20000 Flows"
    );
    assert_eq!(
        format_quota_window_detail(&snap.windows[2], snap.unit.as_deref()),
        "10 / 10 videos · 100%"
    );
    assert_eq!(primary_quota_max_ratio(snap), 0.3);

    let target_ts = parse_iso8601_unix_secs("2026-12-09T12:00:00Z").expect("iso8601");
    assert_eq!(
        parse_iso8601_unix_secs("2026-12-09T20:00:00+08:00"),
        Some(target_ts)
    );
    assert_eq!(
        parse_iso8601_unix_secs("2026-12-09T07:00:00-05:00"),
        Some(target_ts)
    );
    assert_eq!(
        format_quota_reset_countdown(&snap.windows[0], target_ts - 8_100).as_deref(),
        Some("2 小时 15 分钟后重置 · 剩余 2 次重置")
    );
    assert_eq!(
        format_quota_reset_countdown(&snap.windows[1], target_ts),
        None
    );
}

#[core::prelude::v1::test]
fn actionable_unconfigured_surfaces_management_key_prompts_and_deduplicates_shared_pool() {
    let resp = ProviderQuotaResponse {
        fetched_at: 1_700_000_000,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder".into(),
                quota_pool: Some("zenmux-management".into()),
                status: ProviderQuotaStatus::Unconfigured,
                ..Default::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-payg".into(),
                label: "ZenMux PayG".into(),
                quota_pool: Some("zenmux-management".into()),
                status: ProviderQuotaStatus::Unconfigured,
                ..Default::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-global".into(),
                label: "MiniMax Global".into(),
                quota_pool: None,
                status: ProviderQuotaStatus::Unconfigured,
                ..Default::default()
            },
        ],
    };
    let prompts = actionable_unconfigured_quotas(&resp, &[]);
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].provider_id, "zenmux-builder");
    assert_eq!(prompts[0].quota_pool.as_deref(), Some("zenmux-management"));
}

#[core::prelude::v1::test]
fn telemetry_summary_and_trace_helpers_work_cleanly() {
    let rows = vec![
        TraceRow {
            request_id: "req_1".into(),
            started_at_ms: 1_700_000_100_000,
            kind: "inference".into(),
            agent: "claude".into(),
            target: "claude-sonnet-4".into(),
            actual_model: Some("claude-sonnet-4-20250514".into()),
            served_model: Some("claude-sonnet-4-20250514".into()),
            protocol: Some("openai_chat".into()),
            upstream_protocol: Some("anthropic".into()),
            translated: true,
            reasoning_effort: Some("high".into()),
            reasoning_tokens: Some(920),
            provider: "zenmux".into(),
            status: 200,
            total_ms: 2_400,
            ttft_ms: Some(400),
            input_tokens: Some(1_000),
            output_tokens: Some(200),
            cache_read_tokens: Some(800),
            cache_write_tokens: Some(100),
            chain: "claude → zenmux".into(),
            ..TraceRow::default()
        },
        TraceRow {
            request_id: "req_2".into(),
            started_at_ms: 1_700_000_200_000,
            kind: "inference".into(),
            agent: "codex".into(),
            target: "glm-4.7".into(),
            provider: "glm".into(),
            status: 200,
            total_ms: 1_200,
            ttft_ms: Some(200),
            input_tokens: Some(1_000),
            output_tokens: Some(100),
            cache_read_tokens: Some(400),
            cache_write_tokens: None,
            chain: "codex → glm".into(),
            ..TraceRow::default()
        },
        TraceRow {
            request_id: "req_3".into(),
            started_at_ms: 1_700_000_300_000,
            kind: "mcp".into(),
            agent: "claude".into(),
            target: "web_search".into(),
            provider: "MCP".into(),
            status: 200,
            total_ms: 350,
            chain: "claude → MCP".into(),
            ..TraceRow::default()
        },
    ];

    let sum = UsageTelemetrySummary::from_traces_at(&rows, 1_700_000_500);
    assert_eq!(sum.total_requests, 3);
    assert_eq!(sum.today_requests, 3);
    assert_eq!(sum.inference_requests, 2);
    assert_eq!(sum.mcp_requests, 1);
    assert_eq!(sum.total_tokens(), 2_300);
    assert_eq!(sum.reasoning_tokens, 920);
    assert_eq!(sum.cache_read_tokens, 1_200);
    assert_eq!(sum.cache_write_tokens, 100);
    assert_eq!(sum.cache_hit_rate_pct, Some(60.0));
    assert_eq!(sum.avg_ttft_ms, Some(300));
    assert_eq!(sum.p50_ttft_ms, Some(300));
    assert_eq!(sum.avg_latency_ms, Some(1_800));
    assert!((sum.output_tokens_per_sec.expect("tps") - 100.0).abs() < 1e-6);

    assert_eq!(
        trace_route_alias(&rows[0]).as_deref(),
        Some("claude-sonnet-4-20250514")
    );
    assert_eq!(trace_model_mismatch(&rows[0]), None);
    assert_eq!(trace_route_alias(&rows[1]), None);
    assert_eq!(trace_model_mismatch(&rows[1]), None);
    assert_eq!(
        format_trace_protocol(&rows[0]).as_deref(),
        Some("OpenAI Chat → Anthropic Messages")
    );
    assert_eq!(trace_cache_hit_pct(&rows[0]), Some(80));
    assert_eq!(format_effort_label("high"), "high");
    assert_eq!(format_effort_label("xhigh"), "xhigh");
    assert_eq!(format_effort_label("max"), "max");

    assert_eq!(format_token_count(950), "950");
    assert_eq!(format_token_count(12_400), "12.4K");
    assert_eq!(format_token_count(2_000_000), "2M");
    assert_eq!(format_duration_ms(420), "420 ms");
    assert_eq!(format_duration_ms(2_400), "2.4 s");
}

#[core::prelude::v1::test]
fn telemetry_cache_hit_rate_handles_missing_cache_write_only_and_legacy_unnormalized() {
    let no_cache = vec![TraceRow {
        request_id: "nc_1".into(),
        started_at_ms: 1_700_000_100_000,
        kind: "inference".into(),
        input_tokens: Some(2_000),
        output_tokens: Some(300),
        status: 200,
        ..TraceRow::default()
    }];
    let sum_none = UsageTelemetrySummary::from_traces_at(&no_cache, 1_700_000_500);
    assert!(!sum_none.has_cache_data);
    assert_eq!(sum_none.cache_hit_rate_pct, None);

    let write_only = vec![TraceRow {
        request_id: "wo_1".into(),
        started_at_ms: 1_700_000_100_000,
        kind: "inference".into(),
        input_tokens: Some(1_000),
        cache_read_tokens: None,
        cache_write_tokens: Some(600),
        status: 200,
        ..TraceRow::default()
    }];
    let sum_write = UsageTelemetrySummary::from_traces_at(&write_only, 1_700_000_500);
    assert!(sum_write.has_cache_data);
    assert_eq!(sum_write.cache_write_tokens, 600);
    assert_eq!(sum_write.cache_hit_rate_pct, Some(0.0));

    let legacy = vec![TraceRow {
        request_id: "leg_1".into(),
        started_at_ms: 1_700_000_100_000,
        kind: "inference".into(),
        input_tokens: Some(200),
        cache_read_tokens: Some(600),
        cache_write_tokens: Some(200),
        status: 200,
        ..TraceRow::default()
    }];
    let sum_legacy = UsageTelemetrySummary::from_traces_at(&legacy, 1_700_000_500);
    assert!(sum_legacy.has_cache_data);
    assert_eq!(sum_legacy.cache_hit_rate_pct, Some(60.0));
    assert_eq!(trace_cache_hit_pct(&legacy[0]), Some(60));
}

#[core::prelude::v1::test]
fn tool_call_filter_and_badge_cover_model_tool_calls_without_false_positives() {
    let offered_only = TraceRow {
        kind: "inference".into(),
        tools_offered: Some(5),
        ..TraceRow::default()
    };
    assert!(!trace_has_tool_call(&offered_only));
    assert_eq!(format_tool_calls_badge(&offered_only), None);

    let with_calls = TraceRow {
        kind: "inference".into(),
        tools_offered: Some(5),
        tool_calls: vec![
            TraceToolCall {
                name: "read".into(),
                kind: "function".into(),
                count: 2,
            },
            TraceToolCall {
                name: "grep".into(),
                kind: "function".into(),
                count: 1,
            },
            TraceToolCall {
                name: "edit".into(),
                kind: "custom".into(),
                count: 1,
            },
        ],
        ..TraceRow::default()
    };
    assert!(trace_has_tool_call(&with_calls));
    assert_eq!(
        format_tool_calls_badge(&with_calls).as_deref(),
        Some("工具 ×4: read, grep +1")
    );

    let stop_reason_only = TraceRow {
        kind: "inference".into(),
        stop_reason: Some("tool_use".into()),
        ..TraceRow::default()
    };
    assert!(trace_has_tool_call(&stop_reason_only));
    assert_eq!(
        format_tool_calls_badge(&stop_reason_only).as_deref(),
        Some("触发工具调用")
    );
}

#[core::prelude::v1::test]
fn jsonl_and_plain_tracing_log_parser_filters_by_level_and_search() {
    let sample = [
        r#"{"ts":1700000000,"plugin":"gateway","level":"info","target":"zenpie_gateway::server","message":"服务启动完成"}"#,
        r#"{"ts":1700000065,"plugin":"provider-std","level":"warn","target":"","message":"upstream rate limited 429"}"#,
        r#"{"ts":1700000125,"plugin":"gateway","level":"error","target":"gateway","message":"proxy 502 bad gateway"}"#,
        "2026-12-10T14:28:12.345678Z  INFO zenpie_desktop::session: connected to local gateway",
        "2026-12-10 14:29:05 ERROR zenpie_desktop::daemonctl: failed to spawn daemon",
        "  caused by: port 3625 already in use",
        "[boot 1700000200] retrying local daemon startup",
    ]
    .join("\n");

    let all = parse_and_filter_log_tail(&sample, 0, "");
    assert_eq!(all.len(), 7);
    assert_eq!(
        all[0].ts_hms,
        super::log_parser::format_log_ts_hms(1_700_000_000)
    );
    assert_eq!(all[0].level, ParsedLogLevel::Info);
    assert_eq!(
        all[0].source.as_deref(),
        Some("gateway · zenpie_gateway::server")
    );
    assert_eq!(all[0].message, "服务启动完成");

    assert_eq!(all[1].level, ParsedLogLevel::Warn);
    assert_eq!(all[1].source.as_deref(), Some("provider-std"));

    assert_eq!(all[2].level, ParsedLogLevel::Error);
    assert_eq!(all[2].source.as_deref(), Some("gateway"));

    let expected_z = super::log_parser::format_log_ts_hms(
        parse_iso8601_unix_secs("2026-12-10T14:28:12.345678Z").expect("z"),
    );
    assert_eq!(all[3].ts_hms, expected_z);
    assert_eq!(all[3].level, ParsedLogLevel::Info);
    assert_eq!(all[3].source.as_deref(), Some("zenpie_desktop::session"));
    assert_eq!(all[3].message, "connected to local gateway");

    let expected_plain = super::log_parser::format_log_ts_hms(
        parse_iso8601_unix_secs("2026-12-10 14:29:05").expect("plain"),
    );
    assert_eq!(all[4].ts_hms, expected_plain);
    assert_eq!(all[4].level, ParsedLogLevel::Error);
    assert_eq!(all[5].level, ParsedLogLevel::Error);

    assert_eq!(all[6].source.as_deref(), Some("boot"));
    assert_eq!(all[6].level, ParsedLogLevel::Info);

    let infos = parse_and_filter_log_tail(&sample, 1, "");
    assert_eq!(infos.len(), 3);
    let warns = parse_and_filter_log_tail(&sample, 2, "");
    assert_eq!(warns.len(), 1);
    assert_eq!(warns[0].message, "upstream rate limited 429");
    let errors = parse_and_filter_log_tail(&sample, 3, "");
    assert_eq!(errors.len(), 3);
    assert!(errors.iter().any(|l| l.message.contains("proxy 502")));
    assert!(errors.iter().any(|l| l.message.contains("port 3625")));

    let zh_hits = parse_and_filter_log_tail(&sample, 0, "启动完成");
    assert_eq!(zh_hits.len(), 1);
    assert_eq!(zh_hits[0].message, "服务启动完成");

    let mod_hits = parse_and_filter_log_tail(&sample, 3, "daemonctl");
    assert_eq!(mod_hits.len(), 1);
    assert_eq!(mod_hits[0].message, "failed to spawn daemon");
}

#[core::prelude::v1::test]
fn cpui_offscreen_usage_requests_drawer_and_logs_render_cleanly() {
    let now_secs = zenpie_x::now_unix_secs();
    let now_ms = now_secs.saturating_mul(1_000);

    let sample_traces = vec![
        TraceRow {
            request_id: "req_drawer_1".into(),
            started_at_ms: now_ms.saturating_sub(2_000),
            kind: "inference".into(),
            agent: "claude".into(),
            key_id: Some("key_abc12345".into()),
            target: "claude-sonnet-4".into(),
            actual_model: Some("claude-sonnet-4-20250514".into()),
            served_model: Some("claude-sonnet-4-20250514".into()),
            protocol: Some("openai_chat".into()),
            upstream_protocol: Some("anthropic".into()),
            translated: true,
            translation_warnings: vec!["tool_choice mapped to auto".into()],
            reasoning_effort: Some("high".into()),
            reasoning_tokens: Some(420),
            provider: "zenmux".into(),
            status: 200,
            total_ms: 1_850,
            ttft_ms: Some(320),
            input_tokens: Some(2_400),
            output_tokens: Some(360),
            cache_read_tokens: Some(1_800),
            cache_write_tokens: Some(200),
            stop_reason: Some("tool_use".into()),
            tools_offered: Some(8),
            tool_calls: vec![TraceToolCall {
                name: "read_file".into(),
                kind: "function".into(),
                count: 2,
            }],
            hops: vec![TraceHop {
                target: "provider".into(),
                provider: Some("zenmux".into()),
                plugin: Some("provider-zenmux".into()),
                model: Some("claude-sonnet-4-20250514".into()),
                outcome: "ok".into(),
                status: Some(200),
                latency_ms: 1_820,
                translated: true,
                upstream_protocol: Some("anthropic".into()),
                ..Default::default()
            }],
            ..TraceRow::default()
        },
        TraceRow {
            request_id: "req_err_2".into(),
            started_at_ms: now_ms.saturating_sub(5_000),
            kind: "inference".into(),
            agent: "codex".into(),
            target: "gpt-5".into(),
            provider: "openai".into(),
            status: 429,
            total_ms: 210,
            error_summary: Some("Rate limit exceeded".into()),
            ..TraceRow::default()
        },
    ];

    let sample_quotas = ProviderQuotaResponse {
        fetched_at: now_secs,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux".into(),
                label: "ZenMux".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    display: Some("$18.50".into()),
                    tier: Some("Builder".into()),
                    unit: Some("Flows".into()),
                    windows: vec![ProviderQuotaWindow {
                        name: "5 小时".into(),
                        used: Some(420.0),
                        limit: Some(1000.0),
                        usage_percent: Some(42.0),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-mimo".into(),
                provider_id: "mimo-plan".into(),
                label: "MiMo Token Plan".into(),
                quota_pool: Some("mimo-quota".into()),
                status: ProviderQuotaStatus::Unconfigured,
                ..Default::default()
            },
        ],
    };

    let sample_logs = vec![
        LogEntry {
            ts: now_secs.saturating_sub(10),
            plugin: "gateway".into(),
            level: "info".into(),
            target: "server".into(),
            message: "listening on 127.0.0.1:3625".into(),
        },
        LogEntry {
            ts: now_secs.saturating_sub(5),
            plugin: "gateway".into(),
            level: "error".into(),
            target: "upstream".into(),
            message: "upstream timeout".into(),
        },
    ];

    let sample_files = vec![LogFileInfo {
        name: "zenpie-gateway.2026-12-10.log".into(),
        path: "~/.zenpie/logs/zenpie-gateway.2026-12-10.log".into(),
        size_bytes: 2048,
        modified_at: now_secs,
    }];

    for (page, mode, with_drawer) in [
        (PageId::Overview, ThemeMode::Light, false),
        (PageId::Usage, ThemeMode::Light, false),
        (PageId::Requests, ThemeMode::Light, false),
        (PageId::Requests, ThemeMode::Dark, true),
        (PageId::Logs, ThemeMode::Light, false),
    ] {
        let (mut live, _rx) = LiveMatrix::new_for_test();
        live.sse_connected = true;
        live.traces = sample_traces.clone();
        live.selected_trace_id = with_drawer.then(|| "req_drawer_1".into());
        live.provider_quotas = Some(sample_quotas.clone());
        live.pipeline.observers = vec![ObserverRuntimeStatus {
            plugin_id: "observer-usage".into(),
            active: true,
            enabled: true,
            circuit_state: ObserverCircuitState::Closed,
            delivered_events: 42,
            queued: 1,
            dropped_events: 0,
            circuit_open_drops: 0,
            ..Default::default()
        }];
        live.logs = sample_logs.clone();
        live.log_files = sample_files.clone();
        live.selected_log_file = Some("zenpie-gateway.2026-12-10.log".into());
        live.log_tail_content = "2026-12-10T14:28:12Z INFO zenpie_gateway: ready\n".into();
        live.peers = vec![zenpie_api::PeerInfo {
            id: "peer-macbook".into(),
            name: "MacBook Pro Studio".into(),
            zone: zenpie_api::NetworkZone::Intranet,
            health: zenpie_api::PeerHealth::Online,
            latency_ms: Some(12),
            model_count: 8,
            mcp_tool_count: 4,
            ..Default::default()
        }];

        let mut shell = ShellView::new(page.clone(), mode, false);
        shell.live = Some(live);

        let mut target = Offscreen::new(1240.0, 800.0, 1.0).expect("offscreen");
        let theme = if mode == ThemeMode::Dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let mut ctx = Context::new(theme);
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);
        assert!(
            !target.snapshot().pixels.is_empty(),
            "empty render for {page:?}"
        );
    }
}

#[core::prelude::v1::test]
fn mcp_noise_filter_agent_labels_target_labels_and_drawer_effort_work_cleanly() {
    for target in [
        "",
        "—",
        "-",
        "initialize",
        "ping",
        "tools/list",
        "notifications/initialized",
        "notifications/cancelled",
        "resources/list",
        "prompts/list",
        "zenpie_find_tools",
    ] {
        let row = TraceRow {
            kind: "mcp".into(),
            agent: "pi".into(),
            target: target.into(),
            status: 200,
            ..TraceRow::default()
        };
        assert!(
            is_mcp_noise_trace(&row),
            "expected MCP control/discovery row {target:?} to be filtered out"
        );
    }

    let real_mcp = TraceRow {
        kind: "mcp".into(),
        agent: "pi".into(),
        target: "web_search".into(),
        status: 200,
        ..TraceRow::default()
    };
    assert!(!is_mcp_noise_trace(&real_mcp));
    assert_eq!(format_trace_target_label(&real_mcp), "MCPs · web_search");

    let empty_mcp = TraceRow {
        kind: "mcp".into(),
        target: "—".into(),
        ..TraceRow::default()
    };
    assert_eq!(format_trace_target_label(&empty_mcp), "MCPs");

    let prefixed_mcp = TraceRow {
        kind: "mcp".into(),
        target: "MCPs · fetch".into(),
        ..TraceRow::default()
    };
    assert_eq!(format_trace_target_label(&prefixed_mcp), "MCPs · fetch");

    assert_eq!(format_trace_agent("pi"), "Pi");
    assert_eq!(format_trace_agent("agent-codex"), "Codex");
    assert_eq!(format_trace_agent(""), "");
    assert_eq!(format_trace_agent("—"), "");

    let explicit_row = TraceRow {
        kind: "inference".into(),
        reasoning_effort: Some("high".into()),
        ..TraceRow::default()
    };
    assert_eq!(
        format_drawer_reasoning_effort(&explicit_row, Some(true)),
        "high"
    );

    let observed_row = TraceRow {
        kind: "inference".into(),
        reasoning_tokens: Some(256),
        ..TraceRow::default()
    };
    assert_eq!(
        format_drawer_reasoning_effort(&observed_row, None),
        "自动 / 默认开启"
    );

    let non_reasoning_row = TraceRow {
        kind: "inference".into(),
        target: "deepseek-v4.1-flash".into(),
        ..TraceRow::default()
    };
    assert_eq!(
        format_drawer_reasoning_effort(&non_reasoning_row, Some(false)),
        "不支持 / 未开启"
    );
    assert_eq!(
        format_drawer_reasoning_effort(&non_reasoning_row, None),
        "默认（未开启）"
    );

    let compat_disabled_row = TraceRow {
        kind: "inference".into(),
        target: "deepseek-v4.1-flash".into(),
        translation_warnings: vec![
            "dropped:thinking.unsigned_block".into(),
            "disabled:thinking_missing_history_signature".into(),
        ],
        ..TraceRow::default()
    };
    assert_eq!(
        format_drawer_reasoning_effort(&compat_disabled_row, Some(false)),
        "已自动关闭（协议兼容保护）"
    );

    for (raw, expected_substr) in [
        ("dropped:thinking.unsigned_block", "未签名的历史思考内容"),
        (
            "disabled:thinking_missing_history_signature",
            "历史工具调用缺少思考签名",
        ),
        (
            "disabled:thinking_with_forced_tool_choice",
            "强制指定工具调用",
        ),
        ("disabled:thinking_max_tokens_too_small", "最大输出长度"),
        ("dropped:thinking.signature", "不支持透传思考签名"),
        ("dropped:redacted_thinking", "加密思考块"),
        ("omitted:sampling_with_thinking", "温度或采样参数"),
        ("disabled:custom_feature", "因协议兼容限制已自动关闭"),
        ("dropped:custom_field", "目标协议不支持，已自动忽略"),
        ("degraded:custom_schema", "已自动降级兼容处理"),
        ("omitted:custom_param", "按目标模型要求已自动省略"),
    ] {
        let friendly = format_translation_warning(raw);
        assert!(
            friendly.contains(expected_substr)
                && !friendly.starts_with("dropped:")
                && !friendly.starts_with("disabled:"),
            "expected plain Chinese description for {raw:?}, got {friendly:?}"
        );
    }
}

#[core::prelude::v1::test]
fn trace_drawer_renders_full_translated_protocol_and_filters_mcp_noise_rows() {
    let now_ms = zenpie_x::now_unix_secs().saturating_mul(1_000);
    let noise_row = TraceRow {
        request_id: "mcp_noise_1".into(),
        started_at_ms: now_ms.saturating_sub(1_000),
        kind: "mcp".into(),
        agent: "pi".into(),
        target: "—".into(),
        status: 200,
        ..TraceRow::default()
    };
    let translated_row = TraceRow {
        request_id: "req_pi_translated".into(),
        started_at_ms: now_ms.saturating_sub(500),
        kind: "inference".into(),
        agent: "pi".into(),
        key_id: Some("key_hWPIYjHD_V".into()),
        target: "deepseek-v4.1-flash".into(),
        actual_model: Some("opendesign/deepseek-v4.1-flash-202612".into()),
        served_model: Some("deepseek-v4.1-flash-202612".into()),
        protocol: Some("openai_chat".into()),
        upstream_protocol: Some("anthropic".into()),
        translated: true,
        translation_warnings: vec![
            "dropped:thinking.unsigned_block".into(),
            "disabled:thinking_missing_history_signature".into(),
        ],
        provider: "opendesign".into(),
        status: 200,
        total_ms: 960,
        input_tokens: Some(4_200),
        output_tokens: Some(512),
        stop_reason: Some("end_turn".into()),
        ..TraceRow::default()
    };

    // Overview with ONLY MCP noise rows renders the clean empty state instead of `MCPs · —`.
    let (mut live_only_noise, _rx1) = LiveMatrix::new_for_test();
    live_only_noise.traces = vec![noise_row.clone()];
    let mut shell_empty = ShellView::new(PageId::Requests, ThemeMode::Light, false);
    let (live_truly_empty, _rx0) = LiveMatrix::new_for_test();
    shell_empty.live = Some(live_truly_empty);

    let mut shell_filtered = ShellView::new(PageId::Requests, ThemeMode::Light, false);
    shell_filtered.live = Some(live_only_noise);

    let mut target_a = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen a");
    let mut target_b = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen b");
    let mut ctx_a = Context::new(Theme::light());
    let mut ctx_b = Context::new(Theme::light());
    ctx_a.frame(&mut target_a, &mut shell_empty);
    ctx_b.frame(&mut target_b, &mut shell_filtered);
    assert_eq!(
        target_a.snapshot().pixels,
        target_b.snapshot().pixels,
        "Requests page with only legacy MCP handshake noise rows must match clean empty state"
    );

    // Drawer with translated protocol, full model names, Waffle chart, and MAX_TEXT_SCALE (1.25).
    for text_scale in [1.0f32, crate::tokens::MAX_TEXT_SCALE] {
        let (mut live_drawer, _rx2) = LiveMatrix::new_for_test();
        live_drawer.traces = vec![noise_row.clone(), translated_row.clone()];
        live_drawer.selected_trace_id = Some("req_pi_translated".into());
        live_drawer.usage.context_card.viz_mode = super::context_card::ContextVizMode::Waffle;
        live_drawer.usage.detail = Some(zenpie_api::TraceDetailDto {
            available: true,
            reason: None,
            plugin_id: Some("observer-usage".into()),
            found: true,
            has_preview: false,
            trace: Some(zenpie_api::UsageTraceSummaryDto {
                request_id: "req_pi_translated".into(),
                context_breakdown: Some(zenpie_api::ContextBreakdownDto {
                    tokens: 4_200,
                    turns: 3,
                    counted: true,
                    held: false,
                    parts: vec![
                        zenpie_api::ContextPartDto {
                            kind: "system".into(),
                            tokens: 600,
                            items: vec![zenpie_api::ContextItemDto {
                                name: "system_prompt".into(),
                                tag: String::new(),
                                n: 1,
                                tokens: 600,
                            }],
                        },
                        zenpie_api::ContextPartDto {
                            kind: "tools".into(),
                            tokens: 900,
                            items: vec![zenpie_api::ContextItemDto {
                                name: "read_file".into(),
                                tag: "mcp".into(),
                                n: 4,
                                tokens: 900,
                            }],
                        },
                        zenpie_api::ContextPartDto {
                            kind: "memory".into(),
                            tokens: 180,
                            items: Vec::new(),
                        },
                        zenpie_api::ContextPartDto {
                            kind: "chat".into(),
                            tokens: 2_520,
                            items: Vec::new(),
                        },
                    ],
                }),
                ..Default::default()
            }),
        });
        live_drawer.detailed_models = vec![zenpie_api::InferenceModelItem {
            id: "deepseek-v4.1-flash".into(),
            owned_by: "opendesign".into(),
            zone: None,
            env: None,
            protocols: vec!["anthropic".into()],
            translated: true,
            providers: Vec::new(),
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            limit: Some(zenpie_api::ProviderModelLimit {
                context: Some(64_000),
                output: Some(8_192),
            }),
        }];

        let mut shell_drawer = ShellView::new(PageId::Requests, ThemeMode::Light, false);
        shell_drawer.text_scale = text_scale;
        shell_drawer.live = Some(live_drawer);
        let fonts = crate::ui::build_font_set(None, None);
        let mut target_d =
            Offscreen::with_fonts(1320.0, 1280.0, 1.0, &fonts).expect("offscreen drawer");
        let mut theme = Theme::light();
        theme.text_scale = text_scale;
        let mut ctx_d = Context::new(theme);
        ctx_d.frame(&mut target_d, &mut shell_drawer);
        ctx_d.frame(&mut target_d, &mut shell_drawer);
        let snap = target_d.snapshot();
        assert!(!snap.pixels.is_empty());
    }
}

#[core::prelude::v1::test]
fn format_token_count_supports_k_m_b_and_clean_carry_boundaries() {
    let cases: &[(u64, &str)] = &[
        (0, "0"),
        (1, "1"),
        (950, "950"),
        (999, "999"),
        (1_000, "1K"),
        (1_500, "1.5K"),
        (12_400, "12.4K"),
        (282_000, "282K"),
        (337_300, "337.3K"),
        (999_949, "999.9K"),
        // Carry promotion across K -> M boundary (never emits "1000K")
        (999_950, "1M"),
        (999_999, "1M"),
        (1_000_000, "1M"),
        (2_000_000, "2M"),
        (46_900_000, "46.9M"),
        (47_240_000, "47.24M"),
        (890_500_000, "890.5M"),
        (999_900_000, "999.9M"),
        (999_994_999, "999.99M"),
        // Carry promotion across M -> B boundary (never emits "1000M")
        (999_995_000, "1B"),
        (999_999_999, "1B"),
        (1_000_000_000, "1B"),
        (1_050_000_000, "1.05B"),
        (1_200_000_000, "1.2B"),
        (1_230_000_000, "1.23B"),
        (12_400_000_000, "12.4B"),
        (12_340_000_000, "12.34B"),
        (123_456_789_000, "123.46B"),
        (1_000_000_000_000, "1000B"),
    ];
    for &(input, expected) in cases {
        assert_eq!(
            format_token_count(input),
            expected,
            "unexpected token format for {input}"
        );
    }
    assert!(format_token_count(u64::MAX).ends_with('B'));
}

#[core::prelude::v1::test]
fn inflight_snapshot_eviction_blocks_stale_cancelled_resurrection_and_499_renders_cancelled() {
    use zenpie_api::{InFlightRequest, RequestPhase};

    let mut usage = crate::ui::state::usage_state::LiveUsageState::default();
    usage.apply_phase_event(InFlightRequest {
        request_id: "req_esc_cancel".into(),
        kind: "inference".into(),
        agent: Some("claude".into()),
        provider: Some("zenmux".into()),
        model: Some("deepseek-v4.1-flash".into()),
        phase: RequestPhase::Routing,
        started_at_ms: 10_000,
        phase_since_ms: 10_000,
        ..InFlightRequest::default()
    });
    assert_eq!(usage.inflight.len(), 1);

    // Gateway dropped the cancelled flight -> empty snapshot clears active inflight and records terminal.
    usage.set_inflight_snapshot(Vec::new());
    assert!(usage.inflight.is_empty());
    assert_eq!(usage.recent_terminal.len(), 1);
    assert_eq!(usage.recent_terminal[0].req.request_id, "req_esc_cancel");

    // Late out-of-order SSE Routing frame must NOT resurrect the cancelled flight.
    usage.apply_phase_event(InFlightRequest {
        request_id: "req_esc_cancel".into(),
        kind: "inference".into(),
        provider: Some("zenmux".into()),
        phase: RequestPhase::Routing,
        started_at_ms: 10_000,
        phase_since_ms: 10_200,
        ..InFlightRequest::default()
    });
    assert!(
        usage.inflight.is_empty(),
        "late SSE frame must not resurrect a vanished/cancelled in-flight request"
    );

    // Explicit `RequestPhase::Cancelled` SSE event removes flight as non-error Cancelled terminal.
    usage.apply_phase_event(InFlightRequest {
        request_id: "req_esc_sse".into(),
        kind: "inference".into(),
        agent: Some("claude".into()),
        provider: Some("zenmux".into()),
        model: Some("deepseek-v4.1-flash".into()),
        phase: RequestPhase::Routing,
        started_at_ms: 20_000,
        phase_since_ms: 20_000,
        ..InFlightRequest::default()
    });
    assert_eq!(usage.inflight.len(), 1);
    usage.apply_phase_event(InFlightRequest {
        request_id: "req_esc_sse".into(),
        kind: "inference".into(),
        phase: RequestPhase::Cancelled,
        ..InFlightRequest::default()
    });
    assert!(usage.inflight.is_empty());
    let sse_term = usage
        .recent_terminal
        .iter()
        .find(|t| t.req.request_id == "req_esc_sse")
        .expect("cancelled terminal entry");
    assert_eq!(sse_term.req.phase, RequestPhase::Cancelled);
    assert!(
        !sse_term.is_error,
        "client cancel must not be marked as error"
    );
    assert_eq!(sse_term.req.provider.as_deref(), Some("zenmux"));

    // Prune via persisted 499 trace also marks terminal as non-error `RequestPhase::Cancelled`.
    usage.apply_phase_event(InFlightRequest {
        request_id: "req_esc_trace".into(),
        kind: "inference".into(),
        provider: Some("zenmux".into()),
        phase: RequestPhase::Routing,
        started_at_ms: 30_000,
        phase_since_ms: 30_000,
        ..InFlightRequest::default()
    });
    usage.prune_completed_traces(&[TraceRow {
        request_id: "req_esc_trace".into(),
        status: 499,
        error_summary: Some("client disconnected".into()),
        ..TraceRow::default()
    }]);
    assert!(usage.inflight.is_empty());
    let trace_term = usage
        .recent_terminal
        .iter()
        .find(|t| t.req.request_id == "req_esc_trace")
        .expect("pruned 499 terminal entry");
    assert_eq!(trace_term.req.phase, RequestPhase::Cancelled);
    assert!(!trace_term.is_error);

    // A 499 trace row in Requests is classified as Status::Warn and renders cleanly.
    let cancelled_trace = TraceRow {
        request_id: "req_esc_cancel".into(),
        started_at_ms: zenpie_x::now_unix_ms().saturating_sub(1_000),
        kind: "inference".into(),
        agent: "claude".into(),
        target: "deepseek-v4.1-flash".into(),
        provider: "zenmux".into(),
        status: 499,
        total_ms: 420,
        error_summary: Some("client disconnected".into()),
        ..TraceRow::default()
    };
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.traces = vec![cancelled_trace];
    let mut shell = ShellView::new(PageId::Requests, ThemeMode::Dark, false);
    shell.live = Some(live);
    let mut target = Offscreen::new(1240.0, 800.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);
    assert!(!target.snapshot().pixels.is_empty());
}
