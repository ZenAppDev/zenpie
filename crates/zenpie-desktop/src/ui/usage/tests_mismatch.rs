//! Unit and CPUI offscreen visual tests for throughput (`tok/s`) hardening and requested-vs-served
//! model mismatch detection and warning rendering in `ui/usage`.

use cpui::{Bitmap, ClipboardImage, Context, Locale, Offscreen, Theme};

use super::mismatch::{
    ModelMismatch, models_equivalent_for_served, trace_model_mismatch, trace_route_alias,
};
use super::requests::{
    ReasoningBadgeTone, format_effort_label, format_inflight_target_and_tool,
    format_row_reasoning_badge, is_mcp_noise_inflight_req, is_mcp_noise_trace, trace_output_tps,
    trace_status_kind,
};
use super::trace_drawer::format_drawer_reasoning_effort;
use super::{UsageTelemetrySummary, effective_gen_ms};
use crate::federation::TraceRow;
use crate::pages::Status;
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn mk_model_trace(target: &str, actual: &str, served: &str) -> TraceRow {
    TraceRow {
        kind: "inference".into(),
        target: target.into(),
        actual_model: Some(actual.into()),
        served_model: Some(served.into()),
        status: 200,
        ..TraceRow::default()
    }
}

#[core::prelude::v1::test]
fn throughput_guards_prevent_collapsed_ttft_buffered_and_hidden_reasoning_spikes() {
    // 1) Screenshot repro: non-stream / buffered burst (`total=4810`, `ttft=4801`, `out=107`).
    assert_eq!(effective_gen_ms(Some(4_801), 4_810, 107), 4_810);
    let collapsed = TraceRow {
        kind: "inference".into(),
        status: 200,
        total_ms: 4_810,
        ttft_ms: Some(4_801),
        output_tokens: Some(107),
        ..TraceRow::default()
    };
    let tps_collapsed = trace_output_tps(&collapsed).expect("tps");
    assert!(
        (tps_collapsed - (107.0 / 4.81)).abs() < 0.05,
        "got {tps_collapsed}"
    );

    // 2) Hidden server-side reasoning burst (`ttft=4660 >= 75%`, `decode=150`, `out=600`).
    assert_eq!(effective_gen_ms(Some(4_660), 4_810, 600), 4_810);

    // 3) Genuine fast stream (`ttft=150`, `total=1150`, `out=1800`) stays decode-based (1800 tok/s).
    assert_eq!(effective_gen_ms(Some(150), 1_150, 1_800), 1_000);

    // 4) Long prefill + short genuine stream (`ttft=14500`, `total=15000`, `out=25`) stays 50 tok/s.
    assert_eq!(effective_gen_ms(Some(14_500), 15_000, 25), 500);

    // 5) Single output token falls back to total_ms; MCP and zero-output return None.
    assert_eq!(effective_gen_ms(Some(590), 600, 1), 600);
    let mcp = TraceRow {
        kind: "mcp".into(),
        total_ms: 500,
        output_tokens: Some(50),
        ..Default::default()
    };
    let zero = TraceRow {
        kind: "inference".into(),
        total_ms: 500,
        output_tokens: Some(0),
        ..Default::default()
    };
    assert_eq!(trace_output_tps(&mcp), None);
    assert_eq!(trace_output_tps(&zero), None);

    // 6) Aggregate summary is not poisoned by a collapsed-TTFT trace.
    let sum = UsageTelemetrySummary::from_traces_at(&[collapsed], 1_700_000_500);
    assert!(sum.output_tokens_per_sec.expect("agg tps") < 30.0);
}

#[core::prelude::v1::test]
fn model_mismatch_normalizes_benign_aliases_and_flags_real_substitutions() {
    for (exp, srv) in [
        ("claude-sonnet-4-6", "claude-sonnet-4-6"),
        ("GPT-5.4", "gpt-5.4"),
        (
            "openrouter/anthropic/claude-sonnet-4-6",
            "claude-sonnet-4-6",
        ),
        ("models/gemini-2.5-pro", "gemini-2.5-pro"),
        (
            "openrouter/claude-sonnet-4.5:thinking",
            "claude-sonnet-4-5-20250929",
        ),
        ("claude-sonnet-4.6", "claude-sonnet-4-6-20260201"),
        ("gpt-4o", "gpt-4o-2024-11-20"),
        ("gemini-2.5-pro", "gemini-2.5-pro-001"),
        ("gemini-2.5-pro", "gemini-2.5-pro-preview-05-06"),
        ("deepseek-v4.1-flash", "deepseek-v4.1-flash-202612"),
        ("claude-sonnet-4-latest", "claude-sonnet-4-20250514"),
        (
            "us.anthropic.claude-sonnet-4-6-20250514-v1:0",
            "claude-sonnet-4-6-20250514",
        ),
        (
            "claude-sonnet-4-6-20250514",
            "us.anthropic.claude-sonnet-4-6-20250514-v1:0",
        ),
        (
            "eu.anthropic.claude-sonnet-4-6-20250514-v1:0",
            "claude-sonnet-4-6-20250514",
        ),
        (
            "anthropic.claude-sonnet-4-6-20250514-v1:0",
            "claude-sonnet-4-6-20250514",
        ),
        ("apac.amazon.nova-pro-v1:0", "nova-pro"),
        ("global.foo.model-4.5-v1:0", "model-4-5"),
        (
            "bedrock/us.anthropic.claude-sonnet-4-6-20250514-v1:0",
            "claude-sonnet-4-6-20250514",
        ),
        (
            "claude-sonnet-4-6",
            "us.anthropic.claude-sonnet-4-6-20250514-v1:0",
        ),
    ] {
        assert!(
            models_equivalent_for_served(exp, srv),
            "expected benign match: {exp} vs {srv}"
        );
    }

    for (exp, srv) in [
        ("gpt-4o", "gpt-4o-mini"),
        ("gemini-2.5-pro", "gemini-2.5-flash"),
        ("claude-opus-4-6", "claude-sonnet-4-6"),
        ("claude-sonnet-4-6", "claude-haiku-4-5-20251001"),
        ("claude-opus-4-6", "deepseek-chat"),
        ("claude-sonnet-4-6-20250514", "claude-sonnet-4-6-20260101"),
        ("gpt-5.4", "gpt-5.3-codex"),
        ("us.anthropic.claude-opus-4-6-v1:0", "claude-sonnet-4-6"),
        (
            "us.anthropic.claude-sonnet-4-6-20250514-v1:0",
            "claude-sonnet-4-6-20260101",
        ),
        ("deepseek-v4", "deepseek-v3"),
        ("qwen.3-plus", "3-plus"),
        ("gpt-4.5", "5"),
    ] {
        assert!(
            !models_equivalent_for_served(exp, srv),
            "expected mismatch: {exp} vs {srv}"
        );
    }

    // Intentional route-group alias with matching upstream served_model -> neutral alias, Status::Ok.
    let aliased = mk_model_trace("coding-fast", "glm-4.7", "glm-4.7");
    assert_eq!(trace_route_alias(&aliased).as_deref(), Some("glm-4.7"));
    assert_eq!(trace_model_mismatch(&aliased), None);
    assert_eq!(trace_status_kind(&aliased), Status::Ok);

    // Provider-prefix stripping is NOT flagged as alias or mismatch.
    let prefixed = mk_model_trace(
        "openrouter/claude-sonnet-4-6",
        "claude-sonnet-4-6",
        "claude-sonnet-4-6-20250514",
    );
    assert_eq!(trace_route_alias(&prefixed), None);
    assert_eq!(trace_model_mismatch(&prefixed), None);
    assert_eq!(trace_status_kind(&prefixed), Status::Ok);

    // Silent upstream substitution -> ModelMismatch + Status::Warn.
    let swapped = mk_model_trace(
        "claude-opus-4-6",
        "claude-opus-4-6",
        "claude-haiku-4-5-20251001",
    );
    assert_eq!(
        trace_model_mismatch(&swapped),
        Some(ModelMismatch {
            expected: "claude-opus-4-6".into(),
            served: "claude-haiku-4-5-20251001".into(),
        })
    );
    assert_eq!(trace_status_kind(&swapped), Status::Warn);

    // Bedrock dot-prefixed region + -v1:0 is NOT flagged as mismatch or redundant alias.
    let bedrock_ok = mk_model_trace(
        "us.anthropic.claude-sonnet-4-6-20250514-v1:0",
        "us.anthropic.claude-sonnet-4-6-20250514-v1:0",
        "claude-sonnet-4-6-20250514",
    );
    assert_eq!(trace_model_mismatch(&bedrock_ok), None);
    assert_eq!(trace_route_alias(&bedrock_ok), None);
    assert_eq!(trace_status_kind(&bedrock_ok), Status::Ok);

    // Multi-byte UTF-8 route names remain intact through canonicalization (no mojibake).
    assert!(models_equivalent_for_served("中文路由-4.6", "中文路由-4-6"));
    assert!(!models_equivalent_for_served("中文路由甲", "中文路由乙"));
    let zh_alias = mk_model_trace("默认编程路由", "glm-4.7", "glm-4.7");
    assert_eq!(trace_route_alias(&zh_alias).as_deref(), Some("glm-4.7"));
    assert_eq!(trace_model_mismatch(&zh_alias), None);
}

#[core::prelude::v1::test]
fn reasoning_row_badge_and_mcp_noise_alignment_cover_all_cases() {
    assert_eq!(format_effort_label("auto"), "自动");
    let explicit_auto = TraceRow {
        reasoning_effort: Some("auto".into()),
        ..TraceRow::default()
    };
    assert_eq!(
        format_row_reasoning_badge(&explicit_auto),
        Some(("思考: 自动".into(), ReasoningBadgeTone::Accent))
    );
    assert_eq!(
        format_drawer_reasoning_effort(&explicit_auto, Some(true)),
        "自动"
    );

    let explicit_max = TraceRow {
        reasoning_effort: Some("max".into()),
        ..TraceRow::default()
    };
    assert_eq!(
        format_row_reasoning_badge(&explicit_max),
        Some(("思考: max".into(), ReasoningBadgeTone::Accent))
    );

    for off in ["off", "none", "OFF"] {
        let row = TraceRow {
            reasoning_effort: Some(off.into()),
            ..TraceRow::default()
        };
        assert_eq!(
            format_row_reasoning_badge(&row),
            Some(("思考: off".into(), ReasoningBadgeTone::Muted))
        );
    }

    let disabled_by_guard = TraceRow {
        translation_warnings: vec!["disabled:thinking_max_tokens_too_small".into()],
        ..TraceRow::default()
    };
    assert_eq!(
        format_row_reasoning_badge(&disabled_by_guard),
        Some(("思考: 已自动关闭".into(), ReasoningBadgeTone::Warn))
    );

    // Screenshot repro: omitted reasoning_effort yet model produced 60 reasoning tokens.
    let implicit_tokens = TraceRow {
        reasoning_tokens: Some(60),
        ..TraceRow::default()
    };
    assert_eq!(
        format_row_reasoning_badge(&implicit_tokens),
        Some(("思考: 自动".into(), ReasoningBadgeTone::Muted))
    );
    assert_eq!(
        format_drawer_reasoning_effort(&implicit_tokens, Some(true)),
        "自动 / 默认开启"
    );

    let implicit_observed = TraceRow {
        reasoning_observed: true,
        ..TraceRow::default()
    };
    assert_eq!(
        format_row_reasoning_badge(&implicit_observed),
        Some(("思考: 自动".into(), ReasoningBadgeTone::Muted))
    );

    assert_eq!(format_row_reasoning_badge(&TraceRow::default()), None);

    // MCP noise alignment: control methods, en-dash, zenpie_find_tools (bare or prefixed).
    for target in [
        "",
        "—",
        "–",
        "-",
        "roots/list",
        "logging/setLevel",
        "completion/complete",
        "zenpie_find_tools",
        "tool:hub::zenpie_find_tools",
        "notifications/initialized",
        "tools/call",
    ] {
        let tr = TraceRow {
            kind: "mcp".into(),
            target: target.into(),
            status: 200,
            ..TraceRow::default()
        };
        assert!(is_mcp_noise_trace(&tr), "expected noise trace: {target:?}");

        let fl = zenpie_api::InFlightRequest {
            request_id: "r1".into(),
            kind: "mcp".into(),
            agent: Some("pi".into()),
            model: Some(target.into()),
            phase: zenpie_api::RequestPhase::ToolCalling,
            started_at_ms: 1_000,
            ..Default::default()
        };
        assert!(
            is_mcp_noise_inflight_req(&fl),
            "expected noise inflight: {target:?}"
        );
    }

    // MCP provider holding a control method is also treated as noise (aligned with usage_state/tray).
    for ctrl in [
        "initialize",
        "ping",
        "roots/list",
        "notifications/initialized",
    ] {
        let tr = TraceRow {
            kind: "mcp".into(),
            target: "web_search".into(),
            provider: ctrl.into(),
            status: 200,
            ..TraceRow::default()
        };
        assert!(
            is_mcp_noise_trace(&tr),
            "expected provider noise trace: {ctrl:?}"
        );

        let fl = zenpie_api::InFlightRequest {
            request_id: "r_prov".into(),
            kind: "mcp".into(),
            provider: Some(ctrl.into()),
            active_tool: Some("web_search".into()),
            ..Default::default()
        };
        assert!(
            is_mcp_noise_inflight_req(&fl),
            "expected provider noise inflight: {ctrl:?}"
        );
    }

    // Real MCP tool calls stay visible in both traces and inflight.
    let real_mcp_trace = TraceRow {
        kind: "mcp".into(),
        target: "tool:search::web_search".into(),
        status: 200,
        ..TraceRow::default()
    };
    assert!(!is_mcp_noise_trace(&real_mcp_trace));

    let real_mcp_inflight = zenpie_api::InFlightRequest {
        request_id: "r2".into(),
        kind: "mcp".into(),
        agent: Some("pi".into()),
        model: Some("tools/call".into()),
        phase: zenpie_api::RequestPhase::ToolCalling,
        started_at_ms: 1_000,
        active_tool: Some("tool:search::web_search".into()),
        ..Default::default()
    };
    assert!(!is_mcp_noise_inflight_req(&real_mcp_inflight));
    assert_eq!(
        format_inflight_target_and_tool(&real_mcp_inflight),
        ("web_search", Some("web_search"))
    );

    let mcp_model_only = zenpie_api::InFlightRequest {
        request_id: "r3".into(),
        kind: "mcp".into(),
        model: Some("tool:search::fetch_url".into()),
        ..Default::default()
    };
    assert_eq!(
        format_inflight_target_and_tool(&mcp_model_only),
        ("fetch_url", None)
    );

    let inf_with_tool = zenpie_api::InFlightRequest {
        request_id: "r4".into(),
        kind: "inference".into(),
        model: Some("claude-sonnet-4-6".into()),
        active_tool: Some("tool:search::web_search".into()),
        ..Default::default()
    };
    assert_eq!(
        format_inflight_target_and_tool(&inf_with_tool),
        ("claude-sonnet-4-6", Some("web_search"))
    );
}

#[core::prelude::v1::test]
fn cpui_offscreen_requests_mismatch_warning_and_fixed_tps_preview() {
    let now_ms = zenpie_x::now_unix_secs().saturating_mul(1_000);
    let specs = [
        (
            [
                "req_mismatch_1",
                "claude",
                "anthropic",
                "custom-relay",
                "claude-opus-4-6",
                "claude-opus-4-6",
                "claude-haiku-4-5-20251001",
            ],
            [3_000u64, 4_810, 4_801, 3_200, 107],
            Some("key_main"),
        ),
        (
            [
                "req_snapshot_ok",
                "pi",
                "openai_chat",
                "openrouter",
                "openrouter/claude-sonnet-4-6",
                "claude-sonnet-4-6",
                "claude-sonnet-4-6-20250514",
            ],
            [8_000, 2_400, 400, 1_800, 240],
            None,
        ),
        (
            [
                "req_alias_ok",
                "codex",
                "openai_responses",
                "glm",
                "coding-fast",
                "glm-4.7",
                "glm-4.7",
            ],
            [14_000, 1_500, 300, 900, 150],
            None,
        ),
    ];
    let mut traces: Vec<TraceRow> = specs
        .into_iter()
        .map(
            |([id, agent, proto, prov, tgt, act, srv], [ago, tot, ttft, inp, out], key)| {
                let mut r = mk_model_trace(tgt, act, srv);
                r.request_id = id.into();
                r.started_at_ms = now_ms.saturating_sub(ago);
                r.agent = agent.into();
                r.key_id = key.map(str::to_string);
                r.protocol = Some(proto.into());
                r.provider = prov.into();
                r.total_ms = tot;
                r.ttft_ms = Some(ttft);
                r.input_tokens = Some(inp);
                r.output_tokens = Some(out);
                r.stop_reason = Some("end_turn".into());
                r
            },
        )
        .collect();
    traces[1].reasoning_tokens = Some(60);
    traces[2].reasoning_effort = Some("max".into());

    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.sse_connected = true;
    live.traces = traces;

    let mut shell = ShellView::new(PageId::Requests, ThemeMode::Light, false);
    shell.live = Some(live);
    let fonts = crate::ui::build_font_set(None, None);
    let mut off = Offscreen::with_fonts(1360.0, 920.0, 1.0, &fonts).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.set_locale(Locale::zh_cn());
    let dump_dir = std::env::var_os("ZENPIE_DUMP_USAGE_DIR").map(std::path::PathBuf::from);
    for (sel, file) in [
        (None, "usage_requests_list_preview.png"),
        (
            Some("req_mismatch_1"),
            "usage_requests_mismatch_preview.png",
        ),
    ] {
        shell.live.as_mut().expect("live").selected_trace_id = sel.map(str::to_string);
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        let snap = off.snapshot();
        assert!(!snap.pixels.is_empty());
        if let Some(dir) = &dump_dir {
            let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
            for &px in &snap.pixels {
                rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
            }
            let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
            let png = ClipboardImage::from_bitmap(&bmp).expect("png").into_png();
            std::fs::create_dir_all(dir).expect("create dump dir");
            std::fs::write(dir.join(file), png).expect("write png");
        }
    }
}
