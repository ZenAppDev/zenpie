use gpui_kit::*;
use zenpie_api::{
    LogEntry, LogFileInfo, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot,
    ProviderQuotaStatus, ProviderQuotaWindow,
};

use super::log_parser::{ParsedLogLevel, parse_and_filter_log_tail};
use super::requests::{
    format_effort_label, format_tool_calls_badge, format_trace_protocol, trace_cache_hit_pct,
    trace_has_tool_call, trace_model_callout,
};
use super::*;
use crate::federation::TraceRow;
use crate::session::Command;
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
        trace_model_callout(&rows[0]).as_deref(),
        Some("claude-sonnet-4-20250514")
    );
    assert_eq!(trace_model_callout(&rows[1]), None);
    assert_eq!(
        format_trace_protocol(&rows[0]).as_deref(),
        Some("OpenAI → Anthropic")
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
    // No cache fields reported -> cache_hit_rate_pct must be None, not 0.0%.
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

    // Cache write only -> has_cache_data = true, hit rate = 0.0%, write tokens recorded.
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

    // Legacy unnormalized record: input_tokens (200) < cache_read (600) + cache_write (200)
    // Normalized denominator = 200 + 600 + 200 = 1000 -> hit rate = 60.0%.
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
            zenpie_api::TraceToolCall {
                name: "read".into(),
                kind: "function".into(),
                count: 2,
            },
            zenpie_api::TraceToolCall {
                name: "grep".into(),
                kind: "function".into(),
                count: 1,
            },
            zenpie_api::TraceToolCall {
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
fn requests_list_section_disables_flex_shrink_to_prevent_scroll_collapse() {
    let mut section = requests_list_section(&crate::tokens::LIGHT);
    let style = section.style();
    assert_eq!(style.flex_shrink, Some(0.0));
    assert_eq!(style.overflow.y, Some(Overflow::Hidden));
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
fn visual_logs_workspace_clicks_and_retention_inside_shell_scroll() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut emitted = Vec::<Command>::new();
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (mut live, mut cmd_rx) = LiveMatrix::new_for_test();
            live.sse_connected = true;
            live.logs = vec![
                LogEntry {
                    ts: 1_700_000_000,
                    plugin: "gateway".into(),
                    level: "info".into(),
                    target: "server".into(),
                    message: "listening on 127.0.0.1:3625".into(),
                },
                LogEntry {
                    ts: 1_700_000_010,
                    plugin: "gateway".into(),
                    level: "error".into(),
                    target: "upstream".into(),
                    message: "upstream timeout".into(),
                },
            ];
            live.log_files = vec![
                LogFileInfo {
                    name: "zenpie-gateway.2026-12-10.log".into(),
                    path: "~/.zenpie/logs/zenpie-gateway.2026-12-10.log".into(),
                    size_bytes: 2048,
                    modified_at: 1_700_000_100,
                },
                LogFileInfo {
                    name: "zenpie-2026-12-10.jsonl".into(),
                    path: "~/.zenpie/logs/zenpie-2026-12-10.jsonl".into(),
                    size_bytes: 4096,
                    modified_at: 1_700_000_050,
                },
            ];
            live.selected_log_file = Some("zenpie-gateway.2026-12-10.log".into());

            let (shell, cx) = cx.add_window_view(|_, _| {
                let mut s = ShellView::new(PageId::Logs, ThemeMode::Light, false);
                s.reduce_motion = true;
                s.live = Some(live);
                s
            });
            let cx: &mut VisualTestContext = cx;
            let draw = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    _ = window.draw(cx);
                });
            };
            draw(cx);
            draw(cx);

            for (sel, expected) in [
                ("logs-level-1", 1usize),
                ("logs-level-2", 2),
                ("logs-level-3", 3),
            ] {
                let b = cx.debug_bounds(sel).expect("level pill bounds");
                cx.simulate_click(b.center(), gpui_kit::Modifiers::none());
                draw(cx);
                let cur = shell.read_with(cx, |s, cx| {
                    s.logs_view
                        .borrow()
                        .as_ref()
                        .expect("strong logs_view")
                        .read(cx)
                        .level_filter
                });
                assert_eq!(cur, expected);
            }

            let mode1 = cx
                .debug_bounds("logs-mode-1")
                .expect("local log files mode button");
            cx.simulate_click(mode1.center(), gpui_kit::Modifiers::none());
            draw(cx);
            assert!(
                cx.debug_bounds("logs-level-0").is_some()
                    && cx.debug_bounds("logs-level-3").is_some(),
                "level filter must remain visible in Local Log Files mode"
            );

            let file1 = cx.debug_bounds("log-file-1").expect("second log file row");
            cx.simulate_click(file1.center(), gpui_kit::Modifiers::none());
            draw(cx);
            shell.update(cx, |_, cx| cx.notify());
            draw(cx);
            let (sel_file, loading) = shell.read_with(cx, |s, cx| {
                let v = s
                    .logs_view
                    .borrow()
                    .as_ref()
                    .expect("strong logs_view")
                    .read(cx);
                (v.selected_log_file.clone(), v.log_tail_loading)
            });
            assert_eq!(sel_file.as_deref(), Some("zenpie-2026-12-10.jsonl"));
            assert!(loading, "log_tail_loading must not be clobbered by sync()");

            let open_btn = cx
                .debug_bounds("logs-open-dir")
                .expect("open logs dir button");
            cx.simulate_click(open_btn.center(), gpui_kit::Modifiers::none());
            draw(cx);

            while let Ok(cmd) = cmd_rx.try_recv() {
                emitted.push(cmd);
            }

            assert!(
                emitted.iter().any(|c| matches!(c, Command::LoadLogFiles)),
                "expected Command::LoadLogFiles, got: {emitted:?}"
            );
            assert!(
                emitted.iter().any(|c| matches!(
                    c,
                    Command::LoadLogTail { file, lines: 300 } if file == "zenpie-2026-12-10.jsonl"
                )),
                "expected Command::LoadLogTail for zenpie-2026-12-10.jsonl, got: {emitted:?}"
            );
            assert!(
                emitted.iter().any(|c| matches!(c, Command::OpenLogsDir)),
                "expected Command::OpenLogsDir, got: {emitted:?}"
            );
        },
        None,
    );
}
