//! What the operator sees while the backend is working, answering, or refusing.

use zenpie_api::{InFlightRequest, InferenceModelItem, ModelProviderOrigin, RequestPhase};
use zenpie_gui::live::Live;
use zenpie_gui_model::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use zenpie_gui_model::session::{Command, LiveAgentRow, Update};

const CLAUDE: &str = "agent-claude";
const OPUS: &str = "anthropic/opus";
const HAIKU: &str = "anthropic/haiku";

fn row(policy: AgentSyncPolicy) -> LiveAgentRow {
    LiveAgentRow {
        plugin_id: CLAUDE.into(),
        name: "Claude Code".into(),
        version: String::new(),
        active: true,
        detected: true,
        binary_path: None,
        last_snapshot: None,
        rules_support: Default::default(),
        private_state: Default::default(),
        policy,
        launch_status: None,
        capabilities: Default::default(),
    }
}

fn model(id: &str, efforts: &[&str]) -> InferenceModelItem {
    InferenceModelItem {
        id: id.into(),
        owned_by: "Anthropic".into(),
        protocols: vec!["anthropic".into()],
        providers: vec![ModelProviderOrigin {
            plugin: "provider-custom".into(),
            provider: "anthropic".into(),
            label: "Anthropic".into(),
        }],
        reasoning_efforts: efforts.iter().map(|e| e.to_string()).collect(),
        ..Default::default()
    }
}

/// One agent that is off, and two models it could use.
fn live() -> Live {
    let mut live = Live::default();
    live.receive(Update::DetailedModels(vec![
        model(OPUS, &["low", "medium", "high", "max"]),
        model(HAIKU, &["low", "medium"]),
    ]));
    live.receive(Update::Agents(vec![row(AgentSyncPolicy::default())]));
    live
}

fn shown(live: &Live) -> AgentSyncPolicy {
    live.policy(live.agent(CLAUDE).expect("listed")).clone()
}

fn saved(commands: &[Command]) -> AgentSyncPolicy {
    commands
        .iter()
        .find_map(|c| match c {
            Command::SaveAgentSyncPolicy { policy, .. } => Some(policy.clone()),
            _ => None,
        })
        .expect("the change must be sent to the backend")
}

#[test]
fn turning_on_shows_the_model_that_gets_written() {
    let mut live = live();
    let sent = saved(&live.turn(CLAUDE, true));
    assert_eq!(sent.mode, AgentOwnershipMode::Merge);
    assert_eq!(sent.default_model.as_deref(), Some(OPUS));
    assert_eq!(shown(&live), sent);
}

#[test]
fn turning_off_keeps_the_choice_for_next_time() {
    let mut live = live();
    live.turn(CLAUDE, true);
    live.choose(CLAUDE, HAIKU);
    let sent = saved(&live.turn(CLAUDE, false));
    assert_eq!(sent.mode, AgentOwnershipMode::Private);
    assert_eq!(sent.default_model.as_deref(), Some(HAIKU));
}

#[test]
fn a_model_without_the_current_thinking_level_moves_to_the_nearest() {
    let mut live = live();
    live.choose(CLAUDE, OPUS);
    if let Some(mut p) = live.prepare_change(CLAUDE) {
        p.reasoning_effort = Some("max".into());
        live.apply_policy(CLAUDE, p);
    }
    let sent = saved(&live.choose(CLAUDE, HAIKU));
    assert_eq!(sent.reasoning_effort.as_deref(), Some("medium"));
}

#[test]
fn an_answer_to_an_earlier_change_does_not_undo_a_later_one() {
    let mut live = live();
    let first = saved(&live.choose(CLAUDE, OPUS));
    let second = saved(&live.choose(CLAUDE, HAIKU));
    live.receive(Update::Agents(vec![row(first)]));
    assert_eq!(shown(&live).default_model.as_deref(), Some(HAIKU));

    // Once confirmed, the backend's word is final again.
    live.receive(Update::Agents(vec![row(second)]));
    live.receive(Update::Agents(vec![row(AgentSyncPolicy::default())]));
    assert_eq!(shown(&live), AgentSyncPolicy::default());
}

#[test]
fn a_refused_change_goes_back_and_says_why() {
    let mut live = live();
    live.turn(CLAUDE, true);
    let told = live.receive(Update::Error("磁盘已满".into()));
    assert_eq!(told.as_deref(), Some("磁盘已满"));
    assert_eq!(shown(&live), AgentSyncPolicy::default());
}

#[test]
fn choosing_what_is_already_chosen_writes_nothing() {
    let mut live = live();
    live.choose(CLAUDE, OPUS);
    assert!(live.choose(CLAUDE, OPUS).is_empty());
}

#[test]
fn a_character_is_busy_only_while_its_request_runs() {
    let mut live = live();
    let at = |phase| InFlightRequest {
        request_id: "r1".into(),
        agent: Some("claude".into()),
        phase,
        ..Default::default()
    };
    live.receive(Update::RequestPhaseEvent(at(RequestPhase::Thinking)));
    assert_eq!(
        live.activity(CLAUDE).map(|r| r.phase),
        Some(RequestPhase::Thinking)
    );
    live.receive(Update::RequestPhaseEvent(at(RequestPhase::Completed)));
    assert!(live.activity(CLAUDE).is_none() && !live.busy());
}

#[test]
fn takeover_state_separates_pending_transitions_from_confirmed_backend_state() {
    let mut live = live();
    let state = |l: &Live| l.takeover_state(l.agent(CLAUDE).expect("listed"));

    assert_eq!(state(&live), "off");

    let on_policy = saved(&live.turn(CLAUDE, true));
    assert_eq!(state(&live), "applying");

    live.receive(Update::Agents(vec![row(on_policy)]));
    assert_eq!(state(&live), "on");

    let off_policy = saved(&live.turn(CLAUDE, false));
    assert_eq!(state(&live), "restoring");

    live.receive(Update::Agents(vec![row(off_policy)]));
    assert_eq!(state(&live), "off");

    live.turn(CLAUDE, true);
    assert_eq!(state(&live), "applying");
    live.receive(Update::Error("写入失败".into()));
    assert_eq!(state(&live), "off");
}

#[test]
fn terminal_completed_and_failed_outcomes_hold_briefly_then_expire_or_clear_on_next_request() {
    use std::time::{Duration, Instant};

    let mut live = live();
    let req = |id: &str, phase| InFlightRequest {
        request_id: id.into(),
        agent: Some("claude".into()),
        phase,
        ..Default::default()
    };

    live.receive(Update::RequestPhaseEvent(req("r1", RequestPhase::Thinking)));
    live.receive(Update::RequestPhaseEvent(req(
        "r1",
        RequestPhase::Completed,
    )));
    assert!(!live.busy());
    assert_eq!(live.terminal_phase(CLAUDE), Some(RequestPhase::Completed));
    assert_eq!(
        live.terminal_phase_at(CLAUDE, Instant::now() + Duration::from_secs(2)),
        None
    );

    live.receive(Update::RequestPhaseEvent(req("r2", RequestPhase::Failed)));
    assert_eq!(live.terminal_phase(CLAUDE), Some(RequestPhase::Failed));
    assert_eq!(
        live.terminal_phase_at(CLAUDE, Instant::now() + Duration::from_secs(4)),
        Some(RequestPhase::Failed)
    );
    assert_eq!(
        live.terminal_phase_at(CLAUDE, Instant::now() + Duration::from_secs(10)),
        None
    );

    live.receive(Update::RequestPhaseEvent(req("r3", RequestPhase::Routing)));
    assert_eq!(live.terminal_phase(CLAUDE), None);
}

#[test]
fn snapshot_projects_live_usage_and_router_state_cleanly() {
    use zenpie_api::{RouterCandidateDto, RouterConfigDto, RouterRouteDto, UsageSummaryDto};
    use zenpie_gui::snapshot::UiSnapshot;

    let mut live = live();
    live.receive(Update::UsageSummary(UsageSummaryDto {
        available: true,
        range: "today".into(),
        requests: 12,
        error_requests: 1,
        input_tokens: 10_000,
        output_tokens: 2_000,
        total_tokens: 12_000,
        billed_cost_usd: 0.25,
        ..Default::default()
    }));
    live.receive(Update::RouterConfig(RouterConfigDto {
        default_route: Some("coding".into()),
        routes: vec![RouterRouteDto {
            enabled: true,
            name: "coding".into(),
            display_name: Some("编程回退".into()),
            strategy: "failover".into(),
            candidates: vec![RouterCandidateDto {
                enabled: true,
                target: Some("provider".into()),
                provider: Some("anthropic".into()),
                model: "opus".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    }));

    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    let summary = snap.usage_summary.expect("usage summary projected");
    assert_eq!(summary.requests, 12);
    assert_eq!(summary.error_requests, 1);
    assert_eq!(snap.router.default_route.as_deref(), Some("coding"));
    assert_eq!(snap.router.routes.len(), 1);
    assert_eq!(snap.router.routes[0].candidates[0].model, "opus");
    assert_eq!(
        snap.router.routes[0].candidates[0].qualified_id.as_deref(),
        Some(OPUS)
    );
}

#[test]
fn tray_summary_caps_inflight_sorts_quotas_and_gates_today_strip() {
    use zenpie_api::UsageSummaryDto;
    use zenpie_gui::snapshot::{
        UiInFlight, UiQuota, UiQuotaWindow, UiSnapshot, UiTraceRow, UiVendorRow,
    };
    use zenpie_gui::tray::{StatusTone, TrayQuotaDisplay, TraySummary, UsageRange};

    assert_eq!(UsageRange::Today.next(), UsageRange::Days7);
    assert_eq!(UsageRange::Days7.next(), UsageRange::Days30);
    assert_eq!(UsageRange::Days30.next(), UsageRange::Today);

    let base_live = live();
    let mut snap = UiSnapshot::from_live(&base_live, None, Vec::new());

    // 6 concurrent inflight requests across phases -> sorted by phase priority + elapsed, capped at 3.
    snap.inflight = vec![
        UiInFlight {
            kind: "inference".into(),
            input_tokens_est: None,
            request_id: "r1".into(),
            agent_id: "a1".into(),
            agent_name: "Pi".into(),
            canonical_id: "pi".into(),
            agent_icon: None,
            model: Some("deepseek/deepseek-v4".into()),
            provider: Some("DeepSeek".into()),
            phase: "thinking",
            phase_text: "思考中".into(),
            active_tool: None,
            elapsed_secs: 4,
            ttft_ms: None,
            output_tokens_est: None,
            input_tokens: None,
            cache_read_tokens: None,
            live_tps: None,
            context_window: Some(128_000),
        },
        UiInFlight {
            kind: "inference".into(),
            input_tokens_est: None,
            request_id: "r2".into(),
            agent_id: "a2".into(),
            agent_name: "Claude Code".into(),
            canonical_id: "claude".into(),
            agent_icon: None,
            model: Some("anthropic/claude-opus-5-6".into()),
            provider: Some("Anthropic".into()),
            phase: "answering",
            phase_text: "回答中".into(),
            active_tool: None,
            elapsed_secs: 14,
            ttft_ms: Some(340),
            output_tokens_est: Some(1240),
            input_tokens: Some(42_000),
            cache_read_tokens: Some(32_760),
            live_tps: Some(92.4),
            context_window: Some(1_000_000),
        },
        UiInFlight {
            kind: "inference".into(),
            input_tokens_est: None,
            request_id: "r3".into(),
            agent_id: "a3".into(),
            agent_name: "Codex".into(),
            canonical_id: "codex".into(),
            agent_icon: None,
            model: Some("openai/gpt-5.3-codex".into()),
            provider: Some("OpenAI".into()),
            phase: "tool",
            phase_text: "调用工具".into(),
            active_tool: Some("run_command".into()),
            elapsed_secs: 9,
            ttft_ms: Some(410),
            output_tokens_est: Some(280),
            input_tokens: None,
            cache_read_tokens: None,
            live_tps: Some(78.1),
            context_window: Some(256_000),
        },
        UiInFlight {
            kind: "inference".into(),
            input_tokens_est: None,
            request_id: "r4".into(),
            agent_id: "a4".into(),
            agent_name: "Gemini CLI".into(),
            canonical_id: "gemini".into(),
            agent_icon: None,
            model: Some("google/gemini-3.1-pro".into()),
            provider: Some("Google".into()),
            phase: "answering",
            phase_text: "回答中".into(),
            active_tool: None,
            elapsed_secs: 6,
            ttft_ms: Some(390),
            output_tokens_est: Some(510),
            input_tokens: Some(18_000),
            cache_read_tokens: None,
            live_tps: Some(88.0),
            context_window: Some(1_000_000),
        },
        UiInFlight {
            kind: "inference".into(),
            input_tokens_est: None,
            request_id: "r5".into(),
            agent_id: "a5".into(),
            agent_name: "OpenCode".into(),
            canonical_id: "opencode".into(),
            agent_icon: None,
            model: Some("moonshot/kimi-k3".into()),
            provider: Some("Kimi".into()),
            phase: "routing",
            phase_text: "连接中".into(),
            active_tool: None,
            elapsed_secs: 1,
            ttft_ms: None,
            output_tokens_est: None,
            input_tokens: None,
            cache_read_tokens: None,
            live_tps: None,
            context_window: Some(200_000),
        },
        UiInFlight {
            kind: "inference".into(),
            input_tokens_est: None,
            request_id: "r6".into(),
            agent_id: "a6".into(),
            agent_name: "Cursor".into(),
            canonical_id: "cursor".into(),
            agent_icon: None,
            model: Some("anthropic/claude-sonnet-4-6".into()),
            provider: Some("Anthropic".into()),
            phase: "thinking",
            phase_text: "思考中".into(),
            active_tool: None,
            elapsed_secs: 8,
            ttft_ms: None,
            output_tokens_est: None,
            input_tokens: None,
            cache_read_tokens: None,
            live_tps: None,
            context_window: Some(200_000),
        },
    ];

    let mk_vendor = |id: &str, title: &str, quota: Option<UiQuota>| UiVendorRow {
        plugin: "provider-custom".into(),
        id: id.into(),
        name: title.into(),
        plan: String::new(),
        title: title.into(),
        pool: id.into(),
        keys: Vec::new(),
        strategy: "priority".into(),
        address: None,
        models: Vec::new(),
        fetch_state: "ready",
        fetch_error: None,
        quota,
        used_by_agent_ids: Vec::new(),
        auth_methods: Vec::new(),
        keyless: false,
        has_settings: false,
        icon: None,
    };
    let mk_single = |rem: f64, hint: &str| {
        Some(UiQuota {
            used: Some(100.0 - rem),
            remaining: Some(rem),
            text: format!("剩余 {rem:.0}% · {hint}"),
            resets_at: None,
            plan: None,
            balance_text: None,
            windows: Vec::new(),
        })
    };
    let anthropic_multi = Some(UiQuota {
        used: Some(88.0),
        remaining: Some(12.0),
        text: "剩余 12% · 5小时".into(),
        resets_at: None,
        plan: Some("Max".into()),
        balance_text: None,
        windows: vec![
            UiQuotaWindow {
                name: "5小时".into(),
                used: Some(88.0),
                remaining: Some(12.0),
                resets_at: Some("1700259200".into()),
                aside: false,
            },
            UiQuotaWindow {
                name: "本周".into(),
                used: Some(59.0),
                remaining: Some(41.0),
                resets_at: Some("1700432000".into()),
                aside: false,
            },
            UiQuotaWindow {
                name: "Sonnet".into(),
                used: Some(40.0),
                remaining: Some(60.0),
                resets_at: Some("1700432000".into()),
                aside: false,
            },
        ],
    });
    let deepseek_balance = Some(UiQuota {
        used: None,
        remaining: None,
        text: "¥86.40".into(),
        resets_at: None,
        plan: None,
        balance_text: Some("¥86.40".into()),
        windows: Vec::new(),
    });
    snap.vendors = vec![
        mk_vendor("v1", "DeepSeek", deepseek_balance),
        mk_vendor("v2", "OpenAI", mk_single(35.0, "本月")),
        mk_vendor("v3", "Anthropic", anthropic_multi),
        mk_vendor("v4", "Google", mk_single(82.0, "本月")),
        mk_vendor("v5", "OpenRouter", mk_single(18.0, "本月")),
        mk_vendor("v6", "Kimi", None),
    ];

    // Zero-request usage summary must NOT show the bottom usage strip.
    let mut live_zero = live();
    live_zero.receive(Update::UsageSummary(UsageSummaryDto {
        available: true,
        range: "today".into(),
        requests: 0,
        ..Default::default()
    }));
    snap.usage_summary = UiSnapshot::from_live(&live_zero, None, Vec::new()).usage_summary;

    let tray = TraySummary::from_snapshot_at(&snap, 1_700_000_000_000, UsageRange::Today);
    assert!(tray.is_live_mode);
    assert_eq!(tray.live_count, 6);
    assert_eq!(tray.requests.len(), 3);
    assert_eq!(tray.more_live, 3);
    assert_eq!(tray.requests[0].agent_name, "Claude Code");
    assert_eq!(tray.requests[0].model, "claude-opus-5-6");
    assert_eq!(tray.requests[0].tone, StatusTone::Live);
    assert_eq!(tray.requests[0].telemetry_left, "92.4 tok/s  340ms");
    assert_eq!(
        tray.requests[0].telemetry_right,
        "↑42K 缓存78%  ↓~1.2K  14s"
    );
    assert_eq!(tray.requests[1].agent_name, "Gemini CLI");
    assert_eq!(tray.requests[1].telemetry_right, "↑18K  ↓~510  6s");
    assert_eq!(tray.requests[2].agent_name, "Codex");
    assert_eq!(tray.requests[2].telemetry_right, "↓~280  9s");
    assert_eq!(tray.requests[2].tone, StatusTone::Warn);

    assert!(tray.has_quota);
    assert_eq!(tray.vendors.len(), 4);
    assert_eq!(tray.more_vendors, 2);
    // Order: Anthropic (multi-window 12% warn) -> OpenRouter (18% warn) -> OpenAI (35%) -> Google (82%)
    assert_eq!(tray.vendors[0].name, "Anthropic");
    assert_eq!(tray.vendors[0].plan.as_deref(), Some("Max"));
    assert!(tray.vendors[0].warn);
    match &tray.vendors[0].display {
        TrayQuotaDisplay::Meters {
            items,
            more_windows,
        } => {
            assert_eq!(items.len(), 2);
            assert_eq!(*more_windows, 1);
            assert_eq!(items[0].label, "5小时");
            assert_eq!(
                items[0].reset_hint.as_deref(),
                Some(reset_date(1_700_259_200).as_str())
            );
            assert!(items[0].warn);
            assert_eq!(items[1].label, "本周");
        }
        other => panic!("expected multi-window meters, got {other:?}"),
    }
    assert_eq!(tray.vendors[1].name, "OpenRouter");
    assert!(tray.vendors[1].warn);
    assert_eq!(tray.vendors[2].name, "OpenAI");
    assert_eq!(tray.vendors[3].name, "Google");
    assert!(tray.usage.is_none());

    // Balance provider adapts cleanly to Balance primitive (zero fabricated percentage bar).
    let (ds_entry, _) = zenpie_gui::tray::adapt_vendor_quota(&snap.vendors[0]);
    assert_eq!(ds_entry.display, TrayQuotaDisplay::Balance("¥86.40".into()));

    // Idle mode falls back to latest 2 traces with reroute, input/cache, and renders usage strip when requests > 0.
    snap.inflight.clear();
    let now_ms = 1_700_000_120_000;
    snap.traces = vec![
        UiTraceRow {
            kind: "inference".into(),
            request_id: "t1".into(),
            started_at_ms: now_ms - 120_000,
            agent: "Codex".into(),
            canonical_id: "codex".into(),
            agent_icon: None,
            model: "openrouter/gpt-5.3-codex".into(),
            provider: "OpenRouter".into(),
            route_name: Some("coding".into()),
            status: 200,
            total_ms: 4200,
            ttft_ms: Some(520),
            generation_ms: Some(3680),
            tps: Some(74.1),
            input_tokens: Some(42_000),
            output_tokens: Some(510),
            cache_read_tokens: Some(32_400),
            cache_write_tokens: None,
            reasoning_tokens: None,
            context_window: Some(256_000),
            billed_cost_usd: 0.01,
            list_cost_usd: 0.01,
            cache_saved_usd: 0.02,
            translated: false,
            stop_reason: Some("end_turn".into()),
            error_summary: None,
            chain: String::new(),
            tool_calls: Vec::new(),
            hops_count: 2,
            hops: Vec::new(),
        },
        UiTraceRow {
            kind: "inference".into(),
            request_id: "t2".into(),
            started_at_ms: now_ms - 15_000,
            agent: "Pi".into(),
            canonical_id: "pi".into(),
            agent_icon: None,
            model: "deepseek/deepseek-v4".into(),
            provider: "DeepSeek".into(),
            route_name: None,
            status: 429,
            total_ms: 540,
            ttft_ms: None,
            generation_ms: None,
            tps: None,
            input_tokens: Some(3_200),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            cache_write_tokens: None,
            reasoning_tokens: None,
            context_window: Some(128_000),
            billed_cost_usd: 0.0,
            list_cost_usd: 0.0,
            cache_saved_usd: 0.0,
            translated: false,
            stop_reason: None,
            error_summary: Some("上游 429 限流".into()),
            chain: String::new(),
            tool_calls: Vec::new(),
            hops_count: 1,
            hops: Vec::new(),
        },
    ];
    let mut live_used = live();
    live_used.receive(Update::UsageSummary(UsageSummaryDto {
        available: true,
        range: "7d".into(),
        requests: 148,
        input_tokens: 2_100_000,
        cache_read_tokens: 1_640_000,
        total_tokens: 2_100_000,
        billed_cost_usd: 3.42,
        ..Default::default()
    }));
    snap.usage_summary = UiSnapshot::from_live(&live_used, None, Vec::new()).usage_summary;

    let idle_tray = TraySummary::from_snapshot_at(&snap, now_ms, UsageRange::Days7);
    assert!(!idle_tray.is_live_mode);
    assert_eq!(idle_tray.requests.len(), 2);
    assert_eq!(idle_tray.requests[0].status_text, "200 ↻");
    assert_eq!(idle_tray.requests[0].tone, StatusTone::Warn);
    assert_eq!(
        idle_tray.requests[0].telemetry_right,
        "↑42K 缓存77%  ↓510  2 分钟前"
    );
    assert_eq!(idle_tray.requests[1].status_text, "429");
    assert_eq!(idle_tray.requests[1].tone, StatusTone::Error);
    assert!(idle_tray.requests[1].failed);
    let usage = idle_tray.usage.expect("usage strip present");
    assert_eq!(usage.range, UsageRange::Days7);
    assert_eq!(
        usage.summary_text,
        "$3.42   2.10M Token   缓存 78%   148 次"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn tray_resvg_rasterizes_plugin_svgs_and_detects_monochrome_tint() {
    use zenpie_gui::tray::{TraySummary, UsageRange, rasterize_svg_png};

    let mono_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24"><circle cx="12" cy="12" r="9" fill="currentColor"/></svg>"##;
    let (mono_png, mono_template) =
        rasterize_svg_png(mono_svg, 32).expect("monochrome plugin svg rasterizes");
    assert!(mono_template, "currentColor svg must use template tinting");
    assert!(mono_png.starts_with(&[0x89, b'P', b'N', b'G']));

    let color_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="2" y="2" width="20" height="20" rx="5" fill="#e6532c"/></svg>"##;
    let (color_png, color_template) =
        rasterize_svg_png(color_svg, 32).expect("color plugin svg rasterizes");
    assert!(!color_template, "chromatic brand svg must keep full colors");
    assert!(color_png.starts_with(&[0x89, b'P', b'N', b'G']));

    // Verify Layer-2 plugin SVG flows from UiSnapshot.marks into TraySummary.vendors.
    let base_live = live();
    let mut snap = zenpie_gui::snapshot::UiSnapshot::from_live(&base_live, None, Vec::new());
    snap.marks.insert("siliconflow".into(), color_svg.into());
    snap.vendors = vec![zenpie_gui::snapshot::UiVendorRow {
        plugin: "provider-siliconflow".into(),
        id: "siliconflow".into(),
        name: "SiliconFlow".into(),
        plan: String::new(),
        title: "SiliconFlow".into(),
        pool: "siliconflow".into(),
        keys: Vec::new(),
        strategy: "priority".into(),
        address: None,
        models: Vec::new(),
        fetch_state: "ready",
        fetch_error: None,
        quota: None,
        used_by_agent_ids: Vec::new(),
        auth_methods: Vec::new(),
        keyless: false,
        has_settings: false,
        icon: None,
    }];
    let tray = TraySummary::from_snapshot_at(&snap, 1_700_000_000_000, UsageRange::Today);
    assert_eq!(tray.vendors[0].icon_svg.as_deref(), Some(color_svg));
}

#[test]
fn z4_normalized_anthropic_tokens_flow_through_snapshot_and_tray_without_double_counting() {
    use std::collections::BTreeMap;
    use zenpie_api::{
        BillingMode, ModelPricing, RequestTrace, UsageBucketDto, UsageCostInput, UsageSummaryDto,
        UsageTimePointDto, calculate_usage_cost,
    };
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui::tray::{TraySummary, UsageRange};
    use zenpie_gui_model::federation::trace_row;

    // Real Z4 Anthropic normalized prompt contract:
    // raw uncached input = 7_600, cache_read = 32_400, cache_write = 2_000
    // -> Z4 `input_tokens` = 42_000 (TOTAL prompt tokens), `output_tokens` = 510, `total_tokens` = 42_510.
    let now_ms = 1_700_000_120_000u64;
    let z4_trace = RequestTrace {
        request_id: "req-z4-anth-1".into(),
        instance_id: "inst-local".into(),
        started_at_ms: now_ms - 60_000,
        kind: "inference".into(),
        agent: Some("claude".into()),
        model: Some("anthropic/claude-opus-4-6".into()),
        served_model: Some("claude-opus-4-6".into()),
        provider: Some("Anthropic".into()),
        status: 200,
        total_ms: 4_200,
        ttft_ms: Some(420),
        generation_ms: Some(3_780),
        input_tokens: Some(42_000),
        output_tokens: Some(510),
        cache_read_tokens: Some(32_400),
        cache_write_tokens: Some(2_000),
        billed_cost_usd: 0.24,
        ..Default::default()
    };

    // Confirm Z4 pricing contract interprets `input_tokens` as total prompt tokens.
    let pricing = ModelPricing {
        input: Some(15.0),
        output: Some(75.0),
        cache_read: Some(1.5),
        cache_write: Some(18.75),
        ..Default::default()
    };
    let cost = calculate_usage_cost(
        Some(&pricing),
        UsageCostInput {
            input_tokens: z4_trace.input_tokens.unwrap_or(0),
            output_tokens: z4_trace.output_tokens.unwrap_or(0),
            cache_read_tokens: z4_trace.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: z4_trace.cache_write_tokens.unwrap_or(0),
            billing_mode: BillingMode::Payg,
            ..Default::default()
        },
    );
    assert!((cost.input_usd - 7_600.0 * 15.0 / 1_000_000.0).abs() < 1e-9);

    let mut live = live();
    let row = trace_row(&z4_trace, &[]);
    live.receive(Update::Traces(vec![row]));

    let bucket = UsageBucketDto {
        label: Some("Claude Code".into()),
        requests: 1,
        input_tokens: 42_000,
        output_tokens: 510,
        cache_read_tokens: 32_400,
        cache_write_tokens: 2_000,
        billed_cost_usd: 0.24,
        ..Default::default()
    };
    let point = UsageTimePointDto {
        bucket_start_ms: now_ms - 3_600_000,
        bucket_secs: 3600,
        requests: 1,
        input_tokens: 42_000,
        output_tokens: 510,
        cache_read_tokens: 32_400,
        cache_write_tokens: 2_000,
        billed_cost_usd: 0.24,
        ..Default::default()
    };
    live.receive(Update::UsageSummary(UsageSummaryDto {
        available: true,
        range: "today".into(),
        requests: 1,
        input_tokens: 42_000,
        output_tokens: 510,
        cache_read_tokens: 32_400,
        cache_write_tokens: 2_000,
        total_tokens: 42_510,
        cache_hit_rate_pct: None,
        billed_cost_usd: 0.24,
        timeseries: vec![point],
        by_agent: BTreeMap::from([("claude".into(), bucket.clone())]),
        by_model: BTreeMap::from([("claude-opus-4-6".into(), bucket.clone())]),
        by_provider: BTreeMap::from([("Anthropic".into(), bucket)]),
        ..Default::default()
    }));

    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.traces.len(), 1);
    assert_eq!(snap.traces[0].input_tokens, Some(42_000));
    assert_eq!(snap.traces[0].cache_read_tokens, Some(32_400));
    assert_eq!(snap.traces[0].cache_write_tokens, Some(2_000));

    let summary = snap
        .usage_summary
        .as_ref()
        .expect("usage summary projected");
    // Zero double-counting in timeseries and breakdown buckets: total = 42_000 + 510 = 42_510.
    assert_eq!(summary.timeseries[0].total_tokens, 42_510);
    for buckets in [&summary.by_agent, &summary.by_model, &summary.by_provider] {
        assert_eq!(buckets[0].total_tokens, 42_510);
        let pct = buckets[0].cache_hit_rate_pct.expect("cache hit rate");
        let expected_pct = (32_400.0 / 42_000.0) * 100.0;
        assert!(
            (pct - expected_pct).abs() < 1e-6,
            "bucket cache_hit_rate_pct {pct} must be {expected_pct} (no double-counting)"
        );
    }

    let tray_trace = TraySummary::from_snapshot_at(&snap, now_ms, UsageRange::Today);
    assert_eq!(
        tray_trace.requests[0].telemetry_right,
        "↑42K 缓存77%  ↓510  1 分钟前"
    );
    let usage_strip = tray_trace.usage.expect("usage strip present");
    assert_eq!(
        usage_strip.summary_text,
        "$0.24   43K Token   缓存 77%   1 次"
    );

    // Matching inflight request must render identical prompt total & cache percentage.
    live.receive(Update::RequestPhaseEvent(InFlightRequest {
        request_id: "req-z4-anth-live".into(),
        agent: Some("claude".into()),
        model: Some("anthropic/claude-opus-4-6".into()),
        phase: RequestPhase::Answering,
        started_at_ms: now_ms - 5_000,
        input_tokens: Some(42_000),
        cache_read_tokens: Some(32_400),
        output_tokens_est: Some(510),
        ..Default::default()
    }));
    let live_snap = UiSnapshot::from_live(&live, None, Vec::new());
    let tray_live = TraySummary::from_snapshot_at(&live_snap, now_ms, UsageRange::Today);
    assert!(
        tray_live.requests[0]
            .telemetry_right
            .starts_with("↑42K 缓存77%  ↓~510"),
        "inflight telemetry_right mismatch: {}",
        tray_live.requests[0].telemetry_right
    );
}

#[test]
fn subscription_trace_still_projects_list_price_for_live_cost() {
    use zenpie_api::{BillingMode, RequestTrace};
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::federation::trace_row;

    // Subscription billing zeroes the billed cost but keeps the list price, which is
    // what the Live page shows as an estimate when no amount was billed.
    let trace = RequestTrace {
        request_id: "req-sub-1".into(),
        started_at_ms: 1_700_000_120_000,
        kind: "inference".into(),
        agent: Some("claude".into()),
        model: Some("anthropic/claude-opus-4-6".into()),
        provider: Some("Anthropic".into()),
        status: 200,
        input_tokens: Some(42_000),
        output_tokens: Some(510),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        billing_mode: Some(BillingMode::Subscription),
        billed_cost_usd: 0.0,
        list_cost_usd: 0.24,
        ..Default::default()
    };
    let row = trace_row(&trace, &[]);
    assert_eq!(row.billed_cost_micros, 0);
    assert_eq!(row.list_cost_micros, 240_000);

    let mut live = live();
    live.receive(Update::Traces(vec![row]));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.traces.len(), 1);
    assert_eq!(snap.traces[0].billed_cost_usd, 0.0);
    assert_eq!(snap.traces[0].list_cost_usd, 0.24);
    assert_eq!(snap.traces[0].cache_read_tokens, Some(0));

    let value = serde_json::to_value(&snap.traces[0]).expect("serialize UiTraceRow");
    assert_eq!(value["billedCostUsd"].as_f64(), Some(0.0));
    assert_eq!(value["listCostUsd"].as_f64(), Some(0.24));
}

#[test]
fn quota_adapter_handles_aside_only_clamping_iso_reset_and_used_only() {
    use zenpie_gui::snapshot::{UiQuota, UiQuotaWindow, UiVendorRow};
    use zenpie_gui::tray::{TrayQuotaDisplay, adapt_vendor_quota};

    let mk_vendor = |name: &str, quota: UiQuota| UiVendorRow {
        plugin: "provider-test".into(),
        id: name.to_lowercase(),
        name: name.into(),
        plan: String::new(),
        title: name.into(),
        pool: name.to_lowercase(),
        keys: Vec::new(),
        strategy: "priority".into(),
        address: None,
        models: Vec::new(),
        fetch_state: "ready",
        fetch_error: None,
        quota: Some(quota),
        used_by_agent_ids: Vec::new(),
        auth_methods: Vec::new(),
        keyless: false,
        has_settings: false,
        icon: None,
    };

    // 1. `aside`-only windows fall back to rendering aside windows, clamping out-of-range values
    // and formatting ISO `resets_at` timestamps + empty window labels.
    let aside_vendor = mk_vendor(
        "AsideOnly",
        UiQuota {
            used: None,
            remaining: None,
            text: String::new(),
            resets_at: None,
            plan: Some("Pro".into()),
            balance_text: None,
            windows: vec![
                UiQuotaWindow {
                    name: String::new(),
                    used: None,
                    remaining: Some(150.0),
                    resets_at: Some("2099-01-02T18:30:00Z".into()),
                    aside: true,
                },
                UiQuotaWindow {
                    name: "突发".into(),
                    used: None,
                    remaining: Some(-12.0),
                    resets_at: Some("   ".into()),
                    aside: true,
                },
            ],
        },
    );
    let (aside_entry, aside_key) = adapt_vendor_quota(&aside_vendor);
    assert_eq!(aside_key.bucket, 0);
    assert!(aside_entry.warn);
    match aside_entry.display {
        TrayQuotaDisplay::Meters {
            items,
            more_windows,
        } => {
            assert_eq!(more_windows, 0);
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].label, "额度");
            assert_eq!(items[0].ratio, 1.0);
            assert_eq!(items[0].pct_text, "100%");
            assert!(!items[0].warn);
            assert_eq!(
                items[0].reset_hint.as_deref(),
                Some(reset_date(4_071_061_800).as_str())
            );

            assert_eq!(items[1].label, "突发");
            assert_eq!(items[1].ratio, 0.0);
            assert_eq!(items[1].pct_text, "0%");
            assert!(items[1].warn);
            assert_eq!(items[1].reset_hint, None);
        }
        other => panic!("expected Meters for aside-only windows, got {other:?}"),
    }

    // 2. When a non-aside window exists, aside windows are filtered out.
    let mixed_vendor = mk_vendor(
        "Mixed",
        UiQuota {
            used: None,
            remaining: None,
            text: String::new(),
            resets_at: None,
            plan: None,
            balance_text: None,
            windows: vec![
                UiQuotaWindow {
                    name: "主窗口".into(),
                    used: None,
                    remaining: Some(64.0),
                    resets_at: Some("2099-01-03T01:00:00Z".into()),
                    aside: false,
                },
                UiQuotaWindow {
                    name: "附加".into(),
                    used: None,
                    remaining: Some(5.0),
                    resets_at: None,
                    aside: true,
                },
            ],
        },
    );
    let (mixed_entry, _) = adapt_vendor_quota(&mixed_vendor);
    assert!(!mixed_entry.warn);
    match mixed_entry.display {
        TrayQuotaDisplay::Meters { items, .. } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].label, "主窗口");
        }
        other => panic!("expected primary-only Meters, got {other:?}"),
    }

    // 3. `used`-only legacy single-percentage quota (remaining = None) computes 100 - used with clamping.
    let used_only_vendor = mk_vendor(
        "UsedOnly",
        UiQuota {
            used: Some(85.0),
            remaining: None,
            text: "已用 85% · 本月".into(),
            resets_at: None,
            plan: None,
            balance_text: None,
            windows: Vec::new(),
        },
    );
    let (used_entry, used_key) = adapt_vendor_quota(&used_only_vendor);
    assert_eq!(used_key.bucket, 0);
    assert!((used_key.min_remaining - 15.0).abs() < 1e-6);
    assert!(used_entry.warn);
    match used_entry.display {
        TrayQuotaDisplay::Meters { items, .. } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].label, "本月");
            assert!((items[0].ratio - 0.15).abs() < 1e-6);
            assert_eq!(items[0].pct_text, "15%");
            assert!(items[0].warn);
        }
        other => panic!("expected single Meter for used-only quota, got {other:?}"),
    }

    let overflow_used_vendor = mk_vendor(
        "OverflowUsed",
        UiQuota {
            used: Some(135.0),
            remaining: None,
            text: "已用 135%".into(),
            resets_at: None,
            plan: None,
            balance_text: None,
            windows: Vec::new(),
        },
    );
    let (overflow_entry, _) = adapt_vendor_quota(&overflow_used_vendor);
    match overflow_entry.display {
        TrayQuotaDisplay::Meters { items, .. } => {
            assert_eq!(items[0].ratio, 0.0);
            assert_eq!(items[0].pct_text, "0%");
            assert!(items[0].warn);
        }
        other => panic!("expected clamped Meter, got {other:?}"),
    }
}

#[test]
fn snapshot_serialization_redacts_secrets_and_never_emits_plaintext_keys() {
    use zenpie_api::{
        McpServerEnvInfo, McpServerInfo, PoolKeyStatus, PoolStatus, ProviderDescriptorInfo,
        SyncConfigDto, SyncStatus,
    };
    use zenpie_decl::{Assignment, LoadMode, Targets};
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::matrix::{Capability, MatrixRow};
    use zenpie_x::json::json;

    let raw_settings_secret = "sk-plain-provider-secret-do-not-leak-98765";
    let mcp_masked = "sk-mcp-***1234";

    let mut live = live();
    live.receive(Update::Providers(vec![
        ProviderDescriptorInfo {
            plugin_id: "provider-anthropic".into(),
            provider_id: "anthropic".into(),
            name: "Anthropic".into(),
            ..Default::default()
        },
        ProviderDescriptorInfo {
            plugin_id: "provider-custom".into(),
            provider_id: "relay".into(),
            name: "Custom Relay".into(),
            ..Default::default()
        },
    ]));
    live.receive(Update::ProviderStdSettings(json!({
        "instances": {
            "relay": {
                "kind": "openai",
                "base_url": "https://relay.example.com/v1",
                "label": "Custom Relay",
                "api_key": raw_settings_secret
            }
        }
    })));
    live.receive(Update::KeyPools(vec![PoolStatus {
        plugin: "provider-anthropic".into(),
        pool: "anthropic".into(),
        strategy: "priority".into(),
        keys: vec![PoolKeyStatus {
            id: 1,
            label: "primary".into(),
            masked: "sk-ant-***9f2a".into(),
            health: "healthy".into(),
            cooldown_secs: None,
            ..Default::default()
        }],
    }]));
    live.receive(Update::Snapshot(
        Vec::new(),
        vec![MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "secret-mcp".into(),
                label: "Secret MCP".into(),
                enabled: true,
                targets: Targets::Specific {
                    agents: vec!["claude".into()],
                },
                load_mode: LoadMode::Static,
            },
        }],
        Vec::new(),
        Vec::new(),
    ));
    live.receive(Update::McpServers(vec![McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "secret-mcp".into(),
        label: "Secret MCP".into(),
        url: "https://mcp.example.com".into(),
        env: vec![McpServerEnvInfo {
            name: "OPENAI_API_KEY".into(),
            pool: "mcp-secret-pool".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "env-key".into(),
                masked: mcp_masked.into(),
                health: "healthy".into(),
                cooldown_secs: None,
                ..Default::default()
            }],
        }],
        ..Default::default()
    }]));
    live.receive(Update::Sync(SyncStatus {
        enabled: true,
        git_available: true,
        config: SyncConfigDto {
            remote_url: "https://git.example.com/sync.git".into(),
            branch: "main".into(),
            device_name: "macbook".into(),
            has_sync_key: true,
            ..Default::default()
        },
        ..Default::default()
    }));

    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    let json = serde_json::to_string(&snap).expect("serialize UiSnapshot");
    let value: serde_json::Value = serde_json::from_str(&json).expect("parse serialized snapshot");

    assert!(
        !json.contains(raw_settings_secret),
        "UiSnapshot JSON must never leak raw provider settings secrets"
    );
    assert!(
        !json.contains(mcp_masked),
        "UiSnapshot MCP extension must only expose key presence (`given`), not key material"
    );
    assert!(json.contains("sk-ant-***9f2a"));
    assert!(json.contains("\"hasSyncKey\":true"));

    // Verify UiKey JSON object contains only redacted metadata fields (no plaintext key/secret).
    let vendor_keys = value["vendors"]
        .as_array()
        .expect("vendors array")
        .iter()
        .find(|v| v["id"] == "anthropic")
        .and_then(|v| v["keys"].as_array())
        .expect("anthropic keys");
    let key_obj = vendor_keys[0].as_object().expect("key object");
    assert!(key_obj.contains_key("masked"));
    for forbidden in ["key", "secret", "token", "apiKey", "raw", "plaintext"] {
        assert!(
            !key_obj.contains_key(forbidden),
            "UiKey must not serialize forbidden secret field `{forbidden}`"
        );
    }

    let mcp_ext = snap
        .extensions
        .iter()
        .find(|e| e.id == "secret-mcp")
        .expect("mcp extension projected");
    assert!(
        mcp_ext
            .keys
            .iter()
            .any(|k| k.name == "OPENAI_API_KEY" && k.given),
        "env secret key name must be marked given without leaking its value"
    );
}

#[test]
fn notice_and_prefs_projection_covers_appearance_favorites_and_hide_accounts() {
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::i18n::LocalePreference;
    use zenpie_gui_model::prefs::DesktopPrefs;
    use zenpie_gui_model::tokens::AppearanceMode;

    let mut live = live();
    assert_eq!(live.last_notice, None);

    live.receive(Update::Notice("已保存模型路由".into()));
    assert_eq!(live.last_notice.as_deref(), Some("已保存模型路由"));

    let prefs = DesktopPrefs {
        appearance_mode: AppearanceMode::Dark,
        locale: LocalePreference::EnUs,
        close_to_tray: false,
        reduce_motion: true,
        hide_accounts: true,
        favorite_models: vec![OPUS.into()],
        ..Default::default()
    };
    let json = zenpie_x::json::to_string(&prefs).expect("serialize DesktopPrefs");
    let decoded: DesktopPrefs = zenpie_x::json::from_str(&json).expect("deserialize DesktopPrefs");
    assert_eq!(decoded.appearance_mode, AppearanceMode::Dark);
    assert_eq!(decoded.locale, LocalePreference::EnUs);
    assert_eq!(decoded.favorite_models, vec![OPUS]);
    assert!(!decoded.close_to_tray);
    assert!(decoded.hide_accounts);

    let default_json =
        zenpie_x::json::to_string(&DesktopPrefs::default()).expect("default prefs json");
    assert!(
        !default_json.contains("favorite_models"),
        "empty favorite_models should stay omitted for clean desktop.json"
    );

    live.receive(Update::DesktopPrefs(prefs));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.last_notice.as_deref(), Some("已保存模型路由"));
    assert_eq!(snap.prefs.appearance_mode, "dark");
    assert_eq!(snap.prefs.locale, "en-US");
    assert_eq!(snap.prefs.resolved_locale, "en-US");
    assert!(!snap.prefs.close_to_tray);
    assert!(snap.prefs.reduce_motion);
    assert!(snap.prefs.hide_accounts);
    assert_eq!(snap.prefs.favorite_models, vec![OPUS]);

    live.last_notice = None;
    let cleared = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(cleared.last_notice, None);
}

#[test]
fn ota_and_remote_pairing_projection_covers_all_states() {
    use zenpie_api::NetworkZone;
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::session::{OtaSnapshot, RemoteProbeReport};
    use zenpie_x::ota::{
        AssetFamily, OtaStatus, PendingManifest, PreparedUpdate, ReleaseOffer, UpdatePreferences,
        UpdateState,
    };

    let mut live = live();

    // Remote pairing probe + connect projection
    live.receive(Update::RemoteProbeTesting(true));
    assert!(
        UiSnapshot::from_live(&live, None, Vec::new())
            .workspace
            .pairing
            .probing
    );

    live.receive(Update::RemoteProbeResult(Ok(RemoteProbeReport {
        admin_url: "http://10.0.0.5:3626".into(),
        inference_url: "http://10.0.0.5:3625".into(),
        version: "0.4.0-rc.1".into(),
        instance_id: "inst-lab".into(),
        zone: NetworkZone::Intranet,
        model_count: 6,
        latency_ms: 14,
    })));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert!(!snap.workspace.pairing.probing);
    let ok = snap.workspace.pairing.probe_ok.expect("probe ok projected");
    assert_eq!(ok.zone, "intranet");
    assert_eq!(ok.model_count, 6);
    assert_eq!(ok.latency_ms, 14);

    live.receive(Update::RemoteConnectResult(Err("认证失败".into())));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(
        snap.workspace.pairing.connect_error.as_deref(),
        Some("认证失败")
    );

    // OTA state projection: available -> downloading -> ready -> failed
    let offer = ReleaseOffer {
        version: "0.4.0-rc.2".into(),
        tag: "v0.4.0-rc.2".into(),
        asset_name: "zenpie-aarch64-apple-darwin.tar.gz".into(),
        download_url: "https://example.com/zenpie.tar.gz".into(),
        checksum_url: "https://example.com/SHA256SUMS".into(),
        notes_url: Some("https://example.com/releases/v0.4.0-rc.2".into()),
        release_notes: None,
        is_zip: false,
        is_prerelease: true,
    };
    live.receive(Update::GuiOta(OtaSnapshot {
        prefs: UpdatePreferences::default(),
        state: UpdateState::Available(offer.clone()),
        status: OtaStatus::default(),
        topbar_hint: None,
        auto_disabled: false,
    }));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.ota.state, "available");
    assert_eq!(snap.ota.gui.state, "available");
    assert_eq!(snap.ota.available_version.as_deref(), Some("0.4.0-rc.2"));
    assert_eq!(
        snap.ota.notes_url.as_deref(),
        Some("https://example.com/releases/v0.4.0-rc.2")
    );

    live.receive(Update::GuiOta(OtaSnapshot {
        prefs: UpdatePreferences::default(),
        state: UpdateState::Downloading {
            version: "0.4.0-rc.2".into(),
        },
        status: OtaStatus {
            downloaded_bytes: 5_000_000,
            total_bytes: Some(10_000_000),
            offer: Some(offer),
            ..Default::default()
        },
        topbar_hint: None,
        auto_disabled: false,
    }));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.ota.state, "downloading");
    assert_eq!(snap.ota.downloaded_bytes, 5_000_000);
    assert_eq!(snap.ota.total_bytes, Some(10_000_000));

    live.receive(Update::GuiOta(OtaSnapshot {
        prefs: UpdatePreferences::default(),
        state: UpdateState::Ready(PreparedUpdate {
            version: "0.4.0-rc.2".into(),
            manifest_path: std::path::PathBuf::new(),
            manifest: PendingManifest {
                version: "0.4.0-rc.2".into(),
                family: AssetFamily::Gui,
                entries: Vec::new(),
                app_bundle: None,
                relaunch_target: None,
                relaunch_args: Vec::new(),
                release_notes: None,
                notes_url: None,
            },
        }),
        status: OtaStatus::default(),
        topbar_hint: None,
        auto_disabled: false,
    }));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.ota.state, "ready");
    assert_eq!(snap.ota.gui.state, "ready");
    assert_eq!(snap.ota.ready_version.as_deref(), Some("0.4.0-rc.2"));
}

#[test]
fn remote_node_quotas_do_not_overwrite_local_vendor_quotas() {
    use zenpie_api::{
        NetworkZone, ProviderDescriptorInfo, ProviderQuotaEntry, ProviderQuotaResponse,
        ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow, RemoteQuotaNodeStatus,
    };
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui::tray::{TraySummary, UsageRange};

    let mut live = live();
    live.receive(Update::Providers(vec![ProviderDescriptorInfo {
        plugin_id: "provider-anthropic".into(),
        provider_id: "anthropic".into(),
        name: "Anthropic".into(),
        auth: vec!["api_key".into()],
        ..Default::default()
    }]));
    live.receive(Update::KeyPools(vec![zenpie_api::PoolStatus {
        plugin: "provider-anthropic".into(),
        pool: "anthropic".into(),
        keys: vec![zenpie_api::PoolKeyStatus {
            id: 1,
            ..Default::default()
        }],
        ..Default::default()
    }]));
    // Put remote entry BEFORE local entry to verify local quota matching ignores remote entries.
    live.receive(Update::ProviderQuotas(ProviderQuotaResponse {
        fetched_at: 100,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-anthropic".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: ProviderQuotaStatus::Ok,
                node_id: Some("mac-studio".into()),
                node_name: Some("Mac Studio".into()),
                node_zone: Some(NetworkZone::Intranet),
                quota: Some(ProviderQuotaSnapshot {
                    windows: vec![ProviderQuotaWindow {
                        name: "5h".into(),
                        usage_percent: Some(90.0),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-anthropic".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: ProviderQuotaStatus::Ok,
                node_id: None,
                quota: Some(ProviderQuotaSnapshot {
                    windows: vec![ProviderQuotaWindow {
                        name: "5h".into(),
                        usage_percent: Some(20.0),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
        remote_nodes: vec![RemoteQuotaNodeStatus {
            node_id: "mac-studio".into(),
            node_name: "Mac Studio".into(),
            zone: NetworkZone::Intranet,
            reachable: true,
            fetched_at: 100,
            error: None,
        }],
    }));

    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    let local = snap
        .vendors
        .iter()
        .find(|v| v.id == "anthropic")
        .expect("local anthropic vendor");
    assert_eq!(local.quota.as_ref().and_then(|q| q.used), Some(20.0));
    assert_eq!(snap.remote_quotas.len(), 1);
    assert_eq!(snap.remote_quotas[0].node_name, "Mac Studio");
    assert_eq!(snap.remote_quotas[0].quota.used, Some(90.0));
    assert_eq!(snap.remote_quota_nodes.len(), 1);

    let tray = TraySummary::from_snapshot_with_range(&snap, UsageRange::Today);
    assert!(tray.vendors.iter().any(|v| v.name.contains("Mac Studio")));
}

#[test]
fn project_ota_does_not_fake_gateway_version_when_uninstalled_and_keeps_component_states() {
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::session::{InstanceConnectionState, OtaSnapshot};
    use zenpie_x::ota::{OtaStatus, ReleaseOffer, UpdatePreferences, UpdateState};

    let mut live = live();
    live.receive(Update::LocalServiceState {
        state: InstanceConnectionState::NotInstalled,
        version: None,
    });
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert!(snap.ota.gateway.current_version.is_empty());
    assert!(!snap.ota.gui.current_version.is_empty());

    // When both components have independent states/versions, both are preserved faithfully.
    live.receive(Update::LocalServiceState {
        state: InstanceConnectionState::Running,
        version: Some("0.3.9".into()),
    });
    live.receive(Update::GuiOta(OtaSnapshot {
        prefs: UpdatePreferences::default(),
        state: UpdateState::UpToDate,
        status: OtaStatus::default(),
        topbar_hint: None,
        auto_disabled: false,
    }));
    live.receive(Update::GatewayOta(OtaSnapshot {
        prefs: UpdatePreferences::default(),
        state: UpdateState::Available(ReleaseOffer {
            version: "0.4.0-rc.12".into(),
            tag: "v0.4.0-rc.12".into(),
            asset_name: "zenpie-gateway-v0.4.0-rc.12-aarch64-apple-darwin.zip".into(),
            download_url: "https://example.com/gw.zip".into(),
            checksum_url: "https://example.com/gw.zip.sha256".into(),
            notes_url: Some("https://example.com/releases/v0.4.0-rc.12".into()),
            release_notes: None,
            is_zip: true,
            is_prerelease: true,
        }),
        status: OtaStatus::default(),
        topbar_hint: None,
        auto_disabled: false,
    }));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.ota.gateway.current_version, "0.3.9");
    assert_eq!(snap.ota.gui.state, "up_to_date");
    assert_eq!(snap.ota.gateway.state, "available");
    assert_eq!(snap.ota.state, "available");
    assert_eq!(snap.ota.available_version.as_deref(), Some("0.4.0-rc.12"));
}

#[test]
fn workspace_switch_clears_quotas_and_gateway_ota_and_filters_active_remote_node() {
    use zenpie_api::{
        NetworkZone, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot,
        ProviderQuotaStatus, ProviderQuotaWindow, RemoteQuotaNodeStatus,
    };
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::session::{OtaSnapshot, WorkspaceServerSummary, WorkspaceTarget};
    use zenpie_x::ota::{OtaStatus, UpdatePreferences, UpdateState};

    let mut live = live();
    live.receive(Update::GatewayOta(OtaSnapshot {
        prefs: UpdatePreferences::default(),
        state: UpdateState::UpToDate,
        status: OtaStatus::default(),
        topbar_hint: None,
        auto_disabled: false,
    }));
    live.receive(Update::ProviderQuotas(ProviderQuotaResponse {
        fetched_at: 100,
        entries: vec![ProviderQuotaEntry {
            plugin_id: "provider-anthropic".into(),
            provider_id: "anthropic".into(),
            label: "Anthropic".into(),
            status: ProviderQuotaStatus::Ok,
            node_id: Some("mac-studio".into()),
            node_name: Some("Mac Studio".into()),
            node_zone: Some(NetworkZone::Intranet),
            quota: Some(ProviderQuotaSnapshot {
                windows: vec![ProviderQuotaWindow {
                    name: "5h".into(),
                    usage_percent: Some(40.0),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }],
        remote_nodes: vec![RemoteQuotaNodeStatus {
            node_id: "mac-studio".into(),
            node_name: "Mac Studio".into(),
            zone: NetworkZone::Intranet,
            reachable: true,
            fetched_at: 100,
            error: None,
        }],
    }));

    live.receive(Update::UsageSummary(Default::default()));
    live.receive(Update::UsageBudget(Some(Default::default())));
    live.receive(Update::UsageStatus(Default::default()));
    // Switching workspace must clear stats and quotas from the previous node.
    live.receive(Update::WorkspaceState {
        active: WorkspaceTarget::Remote("mac-studio".into()),
        local_inference_url: "http://127.0.0.1:3625".into(),
        servers: vec![WorkspaceServerSummary {
            id: "mac-studio".into(),
            name: "Mac Studio".into(),
            zone: NetworkZone::Intranet,
            env: None,
            inference_url: "http://192.168.1.10:3625".into(),
            admin_url: Some("http://192.168.1.10:3626".into()),
            manageable: true,
            online: Some(true),
            latency_ms: Some(12),
            version: Some("0.4.0-rc.11".into()),
            last_error: None,
        }],
    });
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert!(snap.usage_summary.is_none());
    assert!(snap.usage_budget.is_none());
    assert!(snap.usage_status.is_none());
    assert!(snap.remote_quotas.is_empty());
    assert!(snap.remote_quota_nodes.is_empty());
    assert_eq!(snap.ota.gateway.state, "idle");
    assert_eq!(snap.ota.gateway.current_version, "0.4.0-rc.11");

    // ProviderQuotaEntryUpdated upserts entries, and entries for the active remote node are filtered out.
    live.receive(Update::ProviderQuotaEntryUpdated(ProviderQuotaEntry {
        plugin_id: "provider-anthropic".into(),
        provider_id: "anthropic".into(),
        label: "Anthropic".into(),
        status: ProviderQuotaStatus::Ok,
        node_id: Some("mac-studio".into()),
        node_name: Some("Mac Studio".into()),
        node_zone: Some(NetworkZone::Intranet),
        quota: Some(ProviderQuotaSnapshot {
            windows: vec![ProviderQuotaWindow {
                name: "5h".into(),
                usage_percent: Some(55.0),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    }));
    live.receive(Update::ProviderQuotaEntryUpdated(ProviderQuotaEntry {
        plugin_id: "provider-openai".into(),
        provider_id: "openai".into(),
        label: "OpenAI".into(),
        status: ProviderQuotaStatus::Ok,
        node_id: Some("gpu-box".into()),
        node_name: Some("GPU Box".into()),
        node_zone: Some(NetworkZone::Intranet),
        quota: Some(ProviderQuotaSnapshot {
            windows: vec![ProviderQuotaWindow {
                name: "5h".into(),
                usage_percent: Some(30.0),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    }));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(snap.remote_quotas.len(), 1);
    assert_eq!(snap.remote_quotas[0].node_id, "gpu-box");
    assert_eq!(snap.remote_quotas[0].quota.used, Some(30.0));
}

#[test]
fn locally_installed_plugin_icons_flow_through_snapshot_and_beat_catalog_icons() {
    use std::collections::BTreeMap;
    use zenpie_api::{
        PoolKeyStatus, PoolStatus, ProviderDescriptorInfo, RequestTrace, UsageBucketDto,
        UsageSummaryDto,
    };
    use zenpie_gui::snapshot::{UiAddable, UiSnapshot};
    use zenpie_gui_model::federation::trace_row;
    use zenpie_gui_model::plugins::{
        InstalledPluginRow, LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
    };

    let local_tencent_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10" fill="#006EFF"/></svg>"##;
    let catalog_tencent_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="#999999"/></svg>"##;
    let custom_corp_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="20" height="20" fill="#12AA55"/></svg>"##;
    let custom_addr_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2 2h20v20H2z" fill="currentColor"/></svg>"##;
    let local_agent_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><polygon points="12,2 22,20 2,20" fill="#E6532C"/></svg>"##;

    let mut live = Live::default();
    let mut local_icons = BTreeMap::new();
    local_icons.insert("provider-tencent".into(), local_tencent_svg.into());
    local_icons.insert("acme-llm".into(), custom_corp_svg.into());
    local_icons.insert("provider-custom".into(), custom_addr_svg.into());
    local_icons.insert("agent-mybot".into(), local_agent_svg.into());

    let mk_installed = |id: &str, name: &str, slot: &str, host: PluginHost| InstalledPluginRow {
        id: id.into(),
        name: name.into(),
        version: "0.1.0".into(),
        kind: "wasm".into(),
        slots: vec![slot.into()],
        host,
        source: "local".into(),
        enabled: true,
        active: true,
        state_label: "已激活".into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: Default::default(),
    };

    live.receive(Update::LocalPlugins(LocalPluginsSnapshot {
        installed: vec![
            mk_installed(
                "provider-tencent",
                "腾讯云 TokenHub",
                "provider",
                PluginHost::Gateway,
            ),
            mk_installed(
                "acme-llm",
                "阿克梅内网模型",
                "provider",
                PluginHost::Gateway,
            ),
            mk_installed(
                "provider-custom",
                "自定义模型接口",
                "provider",
                PluginHost::Gateway,
            ),
            mk_installed("agent-mybot", "MyBot", "agent", PluginHost::Local),
        ],
        update_count: 0,
        descriptions: BTreeMap::new(),
        icons: local_icons,
    }));

    // Remote catalog icons arriving AFTER LocalPlugins must NOT overwrite local plugin icons.
    let mut catalog_icons = BTreeMap::new();
    catalog_icons.insert("provider-tencent".into(), catalog_tencent_svg.into());
    live.receive(Update::RemoteCatalog(RemoteCatalogSnapshot {
        icons: catalog_icons.clone(),
        ..Default::default()
    }));
    live.receive(Update::CatalogIcons(catalog_icons));

    live.receive(Update::Providers(vec![
        ProviderDescriptorInfo {
            plugin_id: "provider-tencent".into(),
            provider_id: "tokenhub".into(),
            name: "腾讯云 TokenHub".into(),
            plugin_name: "腾讯云 TokenHub".into(),
            ..Default::default()
        },
        ProviderDescriptorInfo {
            plugin_id: "acme-llm".into(),
            provider_id: "acme-prod".into(),
            name: "阿克梅内网模型".into(),
            plugin_name: "阿克梅内网模型".into(),
            ..Default::default()
        },
    ]));
    live.receive(Update::KeyPools(vec![PoolStatus {
        plugin: "provider-tencent".into(),
        pool: "tokenhub".into(),
        strategy: "priority".into(),
        keys: vec![PoolKeyStatus {
            id: 1,
            label: "default".into(),
            masked: "sk-****".into(),
            health: "healthy".into(),
            weight: 1,
            priority: 0,
            cooldown_secs: None,
        }],
    }]));
    live.receive(Update::DetailedModels(vec![InferenceModelItem {
        id: "tokenhub/hunyuan-turbo".into(),
        owned_by: "Tencent".into(),
        protocols: vec!["openai".into()],
        providers: vec![ModelProviderOrigin {
            plugin: "provider-tencent".into(),
            provider: "tokenhub".into(),
            label: "腾讯云 TokenHub".into(),
        }],
        ..Default::default()
    }]));
    live.receive(Update::Agents(vec![LiveAgentRow {
        plugin_id: "agent-mybot".into(),
        name: "MyBot".into(),
        version: "0.1.0".into(),
        active: true,
        detected: true,
        binary_path: None,
        last_snapshot: None,
        rules_support: Default::default(),
        private_state: Default::default(),
        policy: AgentSyncPolicy::default(),
        launch_status: None,
        capabilities: Default::default(),
    }]));
    live.receive(Update::InFlightSnapshot {
        requested_at: std::time::Instant::now(),
        items: vec![InFlightRequest {
            request_id: "req-mybot".into(),
            agent: Some("mybot".into()),
            model: Some("tokenhub/hunyuan-turbo".into()),
            provider: Some("tokenhub".into()),
            phase: RequestPhase::Answering,
            ..Default::default()
        }],
    });
    live.receive(Update::Traces(vec![trace_row(
        &RequestTrace {
            request_id: "tr-mybot".into(),
            agent: Some("mybot".into()),
            provider: Some("tokenhub".into()),
            status: 200,
            ..Default::default()
        },
        &[],
    )]));
    let mut by_agent = BTreeMap::new();
    by_agent.insert(
        "mybot".into(),
        UsageBucketDto {
            requests: 2,
            input_tokens: 100,
            output_tokens: 50,
            ..Default::default()
        },
    );
    let mut by_provider = BTreeMap::new();
    by_provider.insert(
        "tokenhub".into(),
        UsageBucketDto {
            requests: 2,
            input_tokens: 100,
            output_tokens: 50,
            ..Default::default()
        },
    );
    live.receive(Update::UsageSummary(UsageSummaryDto {
        available: true,
        range: "today".into(),
        requests: 2,
        by_agent,
        by_provider,
        ..Default::default()
    }));

    let snap = UiSnapshot::from_live(&live, None, Vec::new());

    // 1. Local plugin icon wins over remote catalog icon for provider-tencent.
    assert_eq!(live.icon("provider-tencent"), Some(local_tencent_svg));
    assert_eq!(
        snap.marks.get("tencent").map(String::as_str),
        Some(local_tencent_svg)
    );
    assert_eq!(
        snap.marks.get("tokenhub").map(String::as_str),
        Some(local_tencent_svg)
    );
    assert_eq!(
        snap.marks.get("腾讯云 tokenhub").map(String::as_str),
        Some(local_tencent_svg)
    );

    // 2. Non-`provider-` local provider plugin is indexed in marks and addable.
    assert_eq!(
        snap.marks.get("acme-llm").map(String::as_str),
        Some(custom_corp_svg)
    );
    assert_eq!(
        snap.marks.get("acme-prod").map(String::as_str),
        Some(custom_corp_svg)
    );
    assert_eq!(
        snap.marks.get("阿克梅内网模型").map(String::as_str),
        Some(custom_corp_svg)
    );

    // 3. provider-custom does NOT pollute vendor marks, but DOES appear in installed plugins list.
    assert!(!snap.marks.contains_key("provider-custom"));
    assert!(!snap.marks.contains_key("custom"));
    assert_eq!(
        snap.plugins
            .iter()
            .find(|p| p.id == "provider-custom")
            .and_then(|p| p.icon.as_deref()),
        Some(custom_addr_svg)
    );

    // 4. Direct icon fields on UiVendorRow, UiAddable::Ready, UiVendorRef, UiInstalledPlugin.
    assert_eq!(snap.vendors[0].icon.as_deref(), Some(local_tencent_svg));
    assert_eq!(
        snap.choice_vendors[0].icon.as_deref(),
        Some(local_tencent_svg)
    );
    let acme_addable = snap
        .addable
        .iter()
        .find(|a| matches!(a, UiAddable::Ready { plugin, .. } if plugin == "acme-llm"))
        .expect("acme-llm in addable");
    match acme_addable {
        UiAddable::Ready { icon, .. } => assert_eq!(icon.as_deref(), Some(custom_corp_svg)),
        _ => unreachable!(),
    }

    // 5. Local agent icon flows to UiAgent, UiInFlight, UiTraceRow, UiUsageBucket, and UiInstalledPlugin.
    assert_eq!(snap.agents[0].icon.as_deref(), Some(local_agent_svg));
    assert_eq!(
        snap.inflight[0].agent_icon.as_deref(),
        Some(local_agent_svg)
    );
    assert_eq!(snap.traces[0].agent_icon.as_deref(), Some(local_agent_svg));
    let usage = snap.usage_summary.expect("usage summary");
    assert_eq!(usage.by_agent[0].icon.as_deref(), Some(local_agent_svg));
    assert_eq!(
        usage.by_provider[0].icon.as_deref(),
        Some(local_tencent_svg)
    );
    assert_eq!(
        snap.plugins
            .iter()
            .find(|p| p.id == "agent-mybot")
            .and_then(|p| p.icon.as_deref()),
        Some(local_agent_svg)
    );
}

#[test]
fn batch_plugin_updates_mark_updatable_plugins_as_updating() {
    use std::collections::BTreeMap;
    use zenpie_api::{RegistryEntryInfo, RegistrySlot};
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::plugins::{
        CatalogPluginRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost,
        RemoteCatalogSnapshot,
    };

    let mk_installed = |id: &str, ver: &str| InstalledPluginRow {
        id: id.into(),
        name: id.into(),
        version: ver.into(),
        kind: "wasm".into(),
        slots: vec!["provider".into()],
        host: PluginHost::Gateway,
        source: "official".into(),
        enabled: true,
        active: true,
        state_label: "运行中".into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: Default::default(),
    };
    let mk_catalog = |id: &str, ver: &str| CatalogPluginRow {
        source_id: "official".into(),
        entry: RegistryEntryInfo {
            id: id.into(),
            name: id.into(),
            version: ver.into(),
            kind: "wasm".into(),
            slots: vec![RegistrySlot {
                slot: "provider".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        host: PluginHost::Gateway,
        installed: true,
        new_in_registry: false,
        incompatible: None,
    };

    let mut live = Live::default();
    live.receive(Update::LocalPlugins(LocalPluginsSnapshot {
        installed: vec![
            mk_installed("provider-a", "0.1.0"),
            mk_installed("provider-b", "0.2.0"),
        ],
        update_count: 1,
        descriptions: BTreeMap::new(),
        icons: BTreeMap::new(),
    }));
    live.receive(Update::RemoteCatalog(RemoteCatalogSnapshot {
        catalog: vec![
            mk_catalog("provider-a", "0.2.0"),
            mk_catalog("provider-b", "0.2.0"),
        ],
        ..Default::default()
    }));

    live.receive(Update::SafePluginUpdatesRunning(true));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert!(snap.plugins_updating);
    assert!(
        snap.plugins
            .iter()
            .find(|p| p.id == "provider-a")
            .expect("provider-a present")
            .updating
    );
    assert!(
        !snap
            .plugins
            .iter()
            .find(|p| p.id == "provider-b")
            .expect("provider-b present")
            .updating
    );

    live.receive(Update::PluginUpdating {
        plugin_id: "provider-b".into(),
        updating: true,
    });
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert!(
        snap.plugins
            .iter()
            .find(|p| p.id == "provider-b")
            .expect("provider-b present")
            .updating
    );

    live.receive(Update::SafePluginUpdatesRunning(false));
    live.receive(Update::PluginUpdating {
        plugin_id: "provider-b".into(),
        updating: false,
    });
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert!(!snap.plugins_updating);
    assert!(snap.plugins.iter().all(|p| !p.updating));
}

#[test]
fn turning_on_reconciles_effort_even_when_default_model_already_set() {
    use zenpie_gui::snapshot::UiSnapshot;
    let mut live = Live::default();
    live.receive(Update::DetailedModels(vec![
        model(OPUS, &["low", "medium", "high", "max"]),
        model(HAIKU, &["low", "medium"]),
    ]));
    live.receive(Update::Agents(vec![row(AgentSyncPolicy {
        mode: AgentOwnershipMode::Private,
        default_model: Some(OPUS.into()),
        reasoning_effort: None,
        ..AgentSyncPolicy::default()
    })]));
    let mut limits = zenpie_api::ModelPolicyDto::default();
    limits
        .per_agent_reasoning_effort
        .insert("claude".into(), "medium".into());
    live.receive(Update::ModelPolicy(limits));

    // Before turning on, snapshot exposes the effective gateway effort ("medium") rather than None.
    let before = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(
        before
            .agents
            .iter()
            .find(|a| a.id == CLAUDE)
            .and_then(|a| a.effort.as_deref()),
        Some("medium")
    );

    // Turning on settles policy.reasoning_effort even though default_model was already present.
    let sent = saved(&live.turn(CLAUDE, true));
    assert_eq!(sent.mode, AgentOwnershipMode::Merge);
    assert_eq!(sent.default_model.as_deref(), Some(OPUS));
    assert_eq!(sent.reasoning_effort.as_deref(), Some("medium"));
}

#[test]
fn snapshot_effort_stays_none_when_neither_policy_nor_model_policy_set_it() {
    use zenpie_gui::snapshot::UiSnapshot;
    let mut live = Live::default();
    live.receive(Update::DetailedModels(vec![model(
        OPUS,
        &["low", "medium", "high", "xhigh", "max"],
    )]));
    live.receive(Update::Agents(vec![row(AgentSyncPolicy {
        mode: AgentOwnershipMode::Merge,
        default_model: Some(OPUS.into()),
        reasoning_effort: None,
        ..AgentSyncPolicy::default()
    })]));

    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    assert_eq!(
        snap.agents
            .iter()
            .find(|a| a.id == CLAUDE)
            .and_then(|a| a.effort.as_deref()),
        None
    );
}

/// What a reset more than a day away reads, on the clock of the machine that runs the test.
fn reset_date(at: u64) -> String {
    let (_, month, day, hour, minute, ..) = zenpie_x::local_time::civil_local_from_unix_secs(at);
    format!("{month}月{day}日 {hour:02}:{minute:02} 重置")
}

#[test]
fn usage_speed_counts_reasoning_only_once_in_traces_and_breakdowns() {
    use zenpie_api::{UsageBucketDto, UsageSummaryDto};
    use zenpie_gui::snapshot::UiSnapshot;
    use zenpie_gui_model::federation::TraceRow;

    let mut live = live();
    live.receive(Update::Traces(vec![TraceRow {
        output_tokens: Some(500),
        reasoning_tokens: Some(120),
        generation_ms: Some(2_000),
        ..Default::default()
    }]));
    let bucket = UsageBucketDto {
        requests: 1,
        output_tokens: 500,
        reasoning_tokens: 120,
        generation_ms_sum: 2_000,
        ..Default::default()
    };
    live.receive(Update::UsageSummary(UsageSummaryDto {
        available: true,
        requests: 1,
        output_tps: Some(250.0),
        by_model: [("test".into(), bucket)].into(),
        ..Default::default()
    }));
    let snap = UiSnapshot::from_live(&live, None, Vec::new());
    let summary = snap.usage_summary.expect("snapshot should include usage");
    assert_eq!(summary.output_tps, Some(250.0));
    assert_eq!(snap.traces[0].tps, summary.output_tps);
    assert_eq!(summary.by_model[0].avg_tps, summary.output_tps);
}

#[test]
fn stale_updates_cannot_rewind_live_tool_or_resurrect_a_finished_request() {
    let mut live = live();
    let at = |phase, phase_since_ms| InFlightRequest {
        request_id: "distinct".into(),
        kind: "inference".into(),
        started_at_ms: 1,
        phase_since_ms,
        phase,
        input_tokens_est: Some(300),
        active_tool: (phase == RequestPhase::ToolCalling).then(|| "lookup".into()),
        ..Default::default()
    };
    live.receive(Update::RequestPhaseEvent(at(RequestPhase::ToolCalling, 3)));
    live.receive(Update::InFlightSnapshot {
        requested_at: std::time::Instant::now(),
        items: vec![at(RequestPhase::Routing, 1)],
    });
    assert_eq!(
        live.inflight_requests()[0].active_tool.as_deref(),
        Some("lookup")
    );
    live.receive(Update::RequestPhaseEvent(at(RequestPhase::Answering, 4)));
    live.receive(Update::RequestPhaseEvent(at(RequestPhase::Thinking, 2)));
    assert_eq!(live.inflight_requests()[0].phase, RequestPhase::Answering);
    assert!(live.inflight_requests()[0].active_tool.is_none());
    live.receive(Update::RequestPhaseEvent(at(RequestPhase::Completed, 5)));
    live.receive(Update::InFlightSnapshot {
        requested_at: std::time::Instant::now(),
        items: vec![at(RequestPhase::Answering, 4)],
    });
    assert!(!live.busy());
    live.receive(Update::RequestPhaseEvent(InFlightRequest {
        started_at_ms: 10,
        ..at(RequestPhase::Routing, 10)
    }));
    assert!(live.busy());
    live.receive(Update::ActiveConnectionLost);
    assert!(!live.busy());
}

#[test]
fn delayed_snapshots_preserve_new_browser_actions_and_new_requests() {
    let mut live = live();
    let initial = InFlightRequest {
        request_id: "browser-request".into(),
        kind: "mcp".into(),
        started_at_ms: 1000,
        phase_since_ms: 1000,
        phase: RequestPhase::ToolCalling,
        active_tool: Some("browser".into()),
        ..Default::default()
    };
    let requested_at = std::time::Instant::now();
    live.receive(Update::RequestPhaseEvent(InFlightRequest {
        active_tool: Some("browser.snapshot".into()),
        input_tokens_est: Some(9),
        ..initial.clone()
    }));
    for items in [vec![initial.clone()], vec![]] {
        live.receive(Update::InFlightSnapshot {
            requested_at,
            items,
        });
        let flights = live.inflight_requests();
        assert_eq!(flights.len(), 1);
        assert_eq!(flights[0].active_tool.as_deref(), Some("browser.snapshot"));
        assert_eq!(flights[0].input_tokens_est, Some(9));
    }
    // A subsequent fresh snapshot still removes a call whose terminal event was lost.
    live.receive(Update::InFlightSnapshot {
        requested_at: std::time::Instant::now() + std::time::Duration::from_secs(1),
        items: vec![],
    });
    assert!(!live.busy());
    live.receive(Update::InFlightSnapshot {
        requested_at,
        items: vec![initial],
    });
    assert!(!live.busy());
}
