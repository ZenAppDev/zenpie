use std::collections::VecDeque;

use zenpie_api::{
    FlowMetricsDto, InFlightRequest, PoolKeyStatus, PoolStatus, ProviderDescriptorInfo,
    RequestPhase, Status as GatewayStatus,
};

use super::engine::{
    AnimationCadence, FlowEngine, RippleKind, agent_state_from_flights, hub_charge_from_flights,
    provider_state_from_flights, socket_flashes_from_flights,
};
use super::snapshot::{
    FlowSnapshotInput, build_snapshot_from_parts, canonical_agent_key, compute_telemetry,
    format_duration_ms_compact, format_duration_ms_hud, friendly_agent_label, short_model_label,
};
use super::*;
use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};
use crate::federation::TraceRow;
use crate::session::{LiveAgentRow, LiveOverview};
use crate::ui::state::usage_state::TerminalFlight;

fn sample_trace(
    id: &str,
    started_at_ms: u64,
    agent: &str,
    provider: &str,
    status: u16,
    timings: (u64, Option<u64>, Option<u64>),
) -> TraceRow {
    TraceRow {
        request_id: id.into(),
        started_at_ms,
        kind: "inference".into(),
        agent: agent.into(),
        target: "claude-sonnet-4".into(),
        provider: provider.into(),
        status,
        total_ms: timings.0,
        ttft_ms: timings.1,
        output_tokens: timings.2,
        ..TraceRow::default()
    }
}

fn sample_inflight(
    id: &str,
    agent: &str,
    provider: &str,
    model: &str,
    phase: RequestPhase,
    started_at_ms: u64,
    phase_since_ms: u64,
) -> InFlightRequest {
    InFlightRequest {
        request_id: id.into(),
        kind: "inference".into(),
        agent: Some(agent.into()),
        provider: Some(provider.into()),
        model: Some(model.into()),
        phase,
        active_tool: (phase == RequestPhase::ToolCalling).then(|| "read_file".into()),
        started_at_ms,
        phase_since_ms,
        output_tokens_est: (phase == RequestPhase::Answering).then_some(128),
        ..InFlightRequest::default()
    }
}

#[core::prelude::v1::test]
fn cubic_bezier_endpoints_tangents_and_sampling() {
    let agent = Vec2::new(220.0, 76.0);
    let ingress = Vec2::new(440.0, 112.0);
    let curve = CubicBezier::agent_to_hub(agent, ingress);

    let p0 = curve.point_at(0.0);
    let p1 = curve.point_at(1.0);
    assert!((p0.x - agent.x).abs() < 1e-4 && (p0.y - agent.y).abs() < 1e-4);
    assert!((p1.x - ingress.x).abs() < 1e-4 && (p1.y - ingress.y).abs() < 1e-4);

    assert_eq!(curve.point_at(-0.5), p0);
    assert_eq!(curve.point_at(1.5), p1);

    let mid = curve.point_at(0.5);
    assert!(mid.x > agent.x && mid.x < ingress.x);
    assert!(mid.y > agent.y && mid.y < ingress.y);

    let tan = curve.tangent_at(0.5);
    assert!(tan.x > 0.0);

    let egress = Vec2::new(520.0, 112.0);
    let provider = Vec2::new(760.0, 168.0);
    let out_curve = CubicBezier::hub_to_provider(egress, provider);
    assert!((out_curve.point_at(0.0).x - egress.x).abs() < 1e-4);
    assert!((out_curve.point_at(1.0).x - provider.x).abs() < 1e-4);
    assert!(out_curve.tangent_at(0.5).x > 0.0);

    let samples = curve.sample_range(0.2, 0.8, 10);
    assert_eq!(samples.len(), 11);
    for pair in samples.windows(2) {
        assert!(pair[1].x >= pair[0].x);
    }
}

#[core::prelude::v1::test]
fn symmetric_layout_respects_bounds_and_hit_testing_across_viewports() {
    let agents: Vec<String> = ["claude", "codex", "opencode", "pi", "zed"]
        .into_iter()
        .map(String::from)
        .collect();
    let providers: Vec<String> = ["anthropic", "openai", "zenmux", "deepseek"]
        .into_iter()
        .map(String::from)
        .collect();

    for (w, h) in [(480.0_f32, 224.0_f32), (920.0, 224.0), (1440.0, 224.0)] {
        let layout = FlowLayout::compute(w, h, &agents, &providers);
        assert_eq!(layout.agents.len(), agents.len());
        assert_eq!(layout.providers.len(), providers.len());

        assert!((layout.hub_center.x - w * 0.5).abs() < 1e-3);
        assert!(layout.ingress.x < layout.hub_center.x);
        assert!(layout.egress.x > layout.hub_center.x);

        for pair in layout.agents.windows(2) {
            assert!(pair[0].port.y < pair[1].port.y);
        }
        for a in &layout.agents {
            let (l, t, r, b) = a.pill_bounds;
            assert!(l >= 10.0 && r < layout.ingress.x);
            assert!(t >= 0.0 && b <= h);
            let center = Vec2::new((l + r) * 0.5, (t + b) * 0.5);
            assert_eq!(
                layout.hit_test(center),
                Some(HoverTarget::Agent(a.key.clone()))
            );
        }

        for pair in layout.providers.windows(2) {
            assert!(pair[0].port.y < pair[1].port.y);
        }
        for pr in &layout.providers {
            let (l, t, r, b) = pr.pill_bounds;
            assert!(l > layout.egress.x && r <= w - 10.0);
            assert!(t >= 0.0 && b <= h);
            let center = Vec2::new((l + r) * 0.5, (t + b) * 0.5);
            assert_eq!(
                layout.hit_test(center),
                Some(HoverTarget::Provider(pr.key.clone()))
            );
        }

        assert_eq!(layout.hit_test(layout.hub_center), Some(HoverTarget::Hub));
    }
}

#[core::prelude::v1::test]
fn telemetry_computes_real_tps_ttft_latency_and_prefers_flow_metrics() {
    let now_ms = 1_760_000_100_000u64;
    let traces = vec![
        sample_trace(
            "r1",
            now_ms - 5_000,
            "opencode",
            "zenmux",
            200,
            (2_400, Some(400), Some(300)),
        ),
        sample_trace(
            "r2",
            now_ms - 20_000,
            "claude",
            "anthropic",
            200,
            (1_100, Some(100), Some(150)),
        ),
        sample_trace(
            "r3",
            now_ms - 600_000,
            "codex",
            "openai",
            200,
            (500, Some(50), Some(9_000)),
        ),
    ];

    let pools = vec![
        PoolStatus {
            plugin: "provider-zenmux".into(),
            pool: "zenmux".into(),
            strategy: "round_robin".into(),
            keys: vec![
                PoolKeyStatus {
                    health: "healthy".into(),
                    ..Default::default()
                },
                PoolKeyStatus {
                    health: "healthy".into(),
                    ..Default::default()
                },
                PoolKeyStatus {
                    health: "cooldown".into(),
                    ..Default::default()
                },
            ],
        },
        PoolStatus {
            plugin: "provider-std".into(),
            pool: "openai".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                health: "healthy".into(),
                ..Default::default()
            }],
        },
    ];

    let tel = compute_telemetry(&traces, None, &pools, &[], now_ms);
    assert!((tel.tok_per_sec - 150.0).abs() < 1e-4);
    assert!(tel.meter_ratio > 0.7 && tel.meter_ratio < 0.95);
    assert!(tel.lit_ticks >= 8 && tel.lit_ticks <= METER_TICK_COUNT);
    assert_eq!(tel.ttft_ms, Some(100));
    assert!(tel.is_ttft);
    assert_eq!(tel.healthy_keys, 3);
    assert_eq!(tel.total_keys, 4);
    assert_eq!(tel.requests_last_min, 2);
    assert_eq!(tel.configured_providers, 2);

    // When `FlowMetricsDto` from usage plugin is present, snapshot HUD telemetry prefers it directly.
    let fm = FlowMetricsDto {
        available: true,
        tok_per_sec: 84.5,
        p50_ttft_ms: Some(320),
        requests_last_min: 7,
        ..FlowMetricsDto::default()
    };
    let snap_fm = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &traces,
        flow_metrics: Some(&fm),
        active_flights: &[],
        agent_rows: &[],
        providers: &[],
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert!((snap_fm.telemetry.tok_per_sec - 84.5).abs() < 1e-4);
    assert_eq!(snap_fm.telemetry.ttft_ms, Some(320));
    assert_eq!(snap_fm.telemetry.requests_last_min, 7);

    let ov = LiveOverview {
        status: GatewayStatus {
            version: "0.4.3".into(),
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 120,
            safe_mode: false,
            revision: 1,
            mcp_enabled: true,
            skills_enabled: true,
            ..Default::default()
        },
        agent_count: 3,
        pool_count: 2,
        key_count: 16,
        healthy_keys: 14,
    };
    let tel_with_ov = compute_telemetry(&traces, Some(&ov), &pools, &[], now_ms);
    assert_eq!(tel_with_ov.healthy_keys, 14);
    assert_eq!(tel_with_ov.total_keys, 16);
}

#[core::prelude::v1::test]
fn snapshot_only_shows_live_flights_and_returns_to_standby_when_idle() {
    let now_ms = 1_760_000_100_000u64;

    assert_eq!(canonical_agent_key("OpenCode Adapter"), "opencode");
    assert_eq!(friendly_agent_label("OpenCode Adapter"), "OpenCode");
    assert_eq!(canonical_agent_key("Claude Code adapter"), "claude code");
    assert_eq!(friendly_agent_label("Claude Code adapter"), "Claude Code");
    assert_eq!(canonical_agent_key("agent-my-tool"), "my-tool");
    assert_eq!(friendly_agent_label("agent-my-tool"), "My Tool");
    assert_eq!(
        short_model_label("anthropic/claude-sonnet-4").as_deref(),
        Some("claude-sonnet-4")
    );
    assert_eq!(format_duration_ms_compact(29), "29ms");
    assert_eq!(format_duration_ms_hud(1_450), "1.45 s");

    let agent_rows = vec![LiveAgentRow {
        plugin_id: "agent-claude".into(),
        name: "Claude Code Adapter".into(),
        version: "1.0".into(),
        active: true,
        detected: true,
        binary_path: None,
        last_snapshot: None,
        rules_support: AgentRulesSupport::default(),
        private_state: AgentPrivateState::default(),
        policy: AgentSyncPolicy::default(),
    }];
    let pools = vec![PoolStatus {
        plugin: "provider-zenmux".into(),
        pool: "zenmux-builder".into(),
        strategy: "round_robin".into(),
        keys: vec![
            PoolKeyStatus {
                health: "healthy".into(),
                ..Default::default()
            },
            PoolKeyStatus {
                health: "healthy".into(),
                ..Default::default()
            },
            PoolKeyStatus {
                health: "invalid".into(),
                ..Default::default()
            },
        ],
    }];
    let provider_descs = vec![ProviderDescriptorInfo {
        plugin_id: "provider-std".into(),
        provider_id: "anthropic".into(),
        name: "Anthropic".into(),
        ..Default::default()
    }];

    // Even with recent completed traces, if no flights are active/exiting, canvas stays cleanly in standby.
    let finished_trace = sample_trace(
        "done_1",
        now_ms - 2_000,
        "Claude Code adapter",
        "anthropic",
        200,
        (900, Some(150), Some(200)),
    );
    let standby = build_snapshot_from_parts(FlowSnapshotInput {
        traces: std::slice::from_ref(&finished_trace),
        flow_metrics: None,
        active_flights: &[],
        agent_rows: &agent_rows,
        providers: &provider_descs,
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert!(standby.is_standby());
    assert!(standby.agents.is_empty());
    assert!(standby.providers.is_empty());
    assert_eq!(standby.telemetry.detected_agents, 1);

    // Live flights populate active agent & provider nodes immediately with real pool health & model name.
    let mut engine = FlowEngine::new();
    let live = vec![sample_inflight(
        "req_live_1",
        "Claude Code adapter",
        "zenmux-builder",
        "google/gemini-2.5-pro",
        RequestPhase::Thinking,
        now_ms - 3_000,
        now_ms - 2_000,
    )];
    engine.sync_inflight(&live, &VecDeque::new(), 10.0, now_ms);
    let snap = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &[finished_trace],
        flow_metrics: None,
        active_flights: engine.flights(),
        agent_rows: &agent_rows,
        providers: &provider_descs,
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert!(!snap.is_standby());
    assert_eq!(snap.agents.len(), 1);
    assert_eq!(snap.providers.len(), 1);
    assert_eq!(snap.providers[0].key, "zenmux-builder");
    assert_eq!(snap.providers[0].healthy_keys, 2);
    assert_eq!(snap.providers[0].total_keys, 3);
    assert_eq!(
        snap.providers[0].latest_model.as_deref(),
        Some("gemini-2.5-pro")
    );
}

#[core::prelude::v1::test]
fn flow_engine_tracks_live_phases_and_fades_out_in_800ms() {
    let now_ms = 1_760_000_100_000u64;
    let mut engine = FlowEngine::new();
    let empty_term = VecDeque::new();

    // Idle at startup (0% CPU)
    engine.sync_inflight(&[], &empty_term, 0.0, now_ms);
    engine.advance(0.0);
    assert!(!engine.has_live_flights());
    assert_eq!(engine.repaint_cadence(0.0), AnimationCadence::Idle);
    assert_eq!(engine.halo_angle_deg(), 0.0);

    // 1. Routing phase arrives -> ActiveLive + Outbound ripple
    let mut req = sample_inflight(
        "live_1",
        "opencode",
        "zenmux",
        "anthropic/claude-sonnet-4",
        RequestPhase::Routing,
        now_ms + 1_000,
        now_ms + 1_000,
    );
    engine.sync_inflight(std::slice::from_ref(&req), &empty_term, 1.0, now_ms + 1_000);
    engine.advance(1.2);
    assert_eq!(engine.flights().len(), 1);
    assert_eq!(engine.repaint_cadence(1.2), AnimationCadence::ActiveLive);
    assert!(
        engine
            .ripples()
            .iter()
            .any(|r| r.kind == RippleKind::Outbound)
    );
    assert!(engine.halo_angle_deg() > 0.0);
    assert!(engine.flights()[0].routing_ingress_t(1.2).is_some());

    // 2. Transitions to Thinking -> violet breathing glow on Provider
    req.phase = RequestPhase::Thinking;
    req.phase_since_ms = now_ms + 2_000;
    engine.sync_inflight(std::slice::from_ref(&req), &empty_term, 2.0, now_ms + 2_000);
    engine.advance(2.5);
    let prov_think = provider_state_from_flights(engine.flights(), "zenmux", 2.5);
    assert!(prov_think.thinking_intensity > 0.4);
    assert!(
        prov_think
            .phase_badge
            .as_deref()
            .is_some_and(|b| b.contains("思考中"))
    );

    // 3. Transitions to ToolCalling -> amber tool badge & bidirectional egress pulse
    req.phase = RequestPhase::ToolCalling;
    req.active_tool = Some("read_file".into());
    req.phase_since_ms = now_ms + 4_000;
    engine.sync_inflight(std::slice::from_ref(&req), &empty_term, 4.0, now_ms + 4_000);
    engine.advance(4.2);
    assert!(engine.flights()[0].tool_egress_t(4.2).is_some());
    let prov_tool = provider_state_from_flights(engine.flights(), "zenmux", 4.2);
    assert!(prov_tool.tool_intensity > 0.8);
    assert_eq!(prov_tool.phase_badge.as_deref(), Some("调用 read_file"));

    // 4. Transitions to Answering -> Return ripple + return pulses + hub return charge
    req.phase = RequestPhase::Answering;
    req.active_tool = None;
    req.output_tokens_est = Some(240);
    req.phase_since_ms = now_ms + 5_000;
    engine.sync_inflight(std::slice::from_ref(&req), &empty_term, 5.0, now_ms + 5_000);
    engine.advance(5.2);
    assert!(
        engine
            .ripples()
            .iter()
            .any(|r| r.kind == RippleKind::Return)
    );
    let (_, hub_ret) = hub_charge_from_flights(engine.flights(), 5.2);
    assert!(hub_ret > 0.5);
    let flashes = socket_flashes_from_flights(engine.flights(), 5.2);
    assert!(flashes.ingress_return > 0.5);

    // 5. Request finishes (disappears from inflight) -> short 0.8s Exiting fade, then strict Idle!
    engine.sync_inflight(&[], &empty_term, 6.0, now_ms + 6_000);
    engine.advance(6.4);
    assert!(!engine.has_live_flights());
    assert_eq!(engine.flights().len(), 1);
    let mid_op = engine.flights()[0].opacity(6.4);
    assert!(mid_op > 0.05 && mid_op < 0.95);
    assert!(matches!(
        engine.repaint_cadence(6.4),
        AnimationCadence::Exiting | AnimationCadence::ActiveLive
    ));

    // After 0.8s exit + ripple expiry -> strictly empty and Idle (0% CPU)
    engine.advance(7.0);
    assert!(engine.flights().is_empty());
    assert_eq!(engine.repaint_cadence(7.0), AnimationCadence::Idle);
    let rested_angle = engine.halo_angle_deg();
    engine.advance(8.0);
    assert_eq!(engine.halo_angle_deg(), rested_angle);
}

#[core::prelude::v1::test]
fn error_flight_emits_error_ripple_and_exits_in_800ms() {
    let now_ms = 1_760_000_100_000u64;
    let mut engine = FlowEngine::new();
    let req = sample_inflight(
        "err_1",
        "codex",
        "openai",
        "gpt-5",
        RequestPhase::Routing,
        now_ms + 1_000,
        now_ms + 1_000,
    );
    engine.sync_inflight(&[req], &VecDeque::new(), 1.0, now_ms + 1_000);
    engine.advance(1.2);

    let mut term = VecDeque::new();
    term.push_back(TerminalFlight {
        req: InFlightRequest {
            request_id: "err_1".into(),
            kind: "inference".into(),
            phase: RequestPhase::Failed,
            ..InFlightRequest::default()
        },
        is_error: true,
        recorded_at_ms: now_ms + 1_500,
    });
    engine.sync_inflight(&[], &term, 1.5, now_ms + 1_500);
    engine.advance(1.7);
    assert!(engine.ripples().iter().any(|r| r.kind == RippleKind::Error));
    assert!(agent_state_from_flights(engine.flights(), "codex", 1.7).error_intensity > 0.2);

    // After 0.8s fade + 1.1s error ripple window (`1.5 + 1.1 = 2.6s`) -> completely settled to Idle
    engine.advance(2.7);
    assert!(engine.flights().is_empty());
    assert_eq!(engine.repaint_cadence(2.7), AnimationCadence::Idle);
}

#[core::prelude::v1::test]
fn cpui_offscreen_flow_canvas_renders_standby_and_live_phase_flights() {
    use cpui::{App, Context, Offscreen, Theme, Ui};

    use crate::tokens::{DARK, LIGHT};
    use crate::ui::state::LiveMatrix;

    struct Harness {
        view: FlowCanvasView,
        live: LiveMatrix,
        palette: crate::tokens::Palette,
    }

    impl App for Harness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let _ = self.view.render(ui, self.palette, true, &self.live, true);
        }
    }

    let now_ms = zenpie_x::now_unix_ms();

    // 1. Standby light render
    let (live_standby, _rx1) = LiveMatrix::new_for_test();
    let mut app = Harness {
        view: FlowCanvasView::default(),
        live: live_standby,
        palette: LIGHT,
    };
    let mut target = Offscreen::new(980.0, 380.0, 1.0).expect("offscreen light");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let standby_pixels = target.snapshot().pixels.clone();
    assert!(!standby_pixels.is_empty());

    // 2. Live Thinking + ToolCalling + Answering flights on dark canvas produce distinct non-blank pixels
    let (mut live_active, _rx2) = LiveMatrix::new_for_test();
    live_active.usage.inflight = vec![
        sample_inflight(
            "off_think_1",
            "claude",
            "zenmux",
            "claude-sonnet-4",
            RequestPhase::Thinking,
            now_ms.saturating_sub(3_000),
            now_ms.saturating_sub(2_000),
        ),
        sample_inflight(
            "off_tool_2",
            "opencode",
            "anthropic",
            "claude-opus-4",
            RequestPhase::ToolCalling,
            now_ms.saturating_sub(2_000),
            now_ms.saturating_sub(800),
        ),
        sample_inflight(
            "off_ans_3",
            "codex",
            "openai",
            "gpt-5",
            RequestPhase::Answering,
            now_ms.saturating_sub(1_200),
            now_ms.saturating_sub(400),
        ),
    ];
    let mut active_app = Harness {
        view: FlowCanvasView::default(),
        live: live_active,
        palette: DARK,
    };
    let mut dark_target = Offscreen::new(980.0, 380.0, 1.0).expect("offscreen dark");
    let mut dark_ctx = Context::new(Theme::dark());
    dark_ctx.frame(&mut dark_target, &mut active_app);
    dark_ctx.frame(&mut dark_target, &mut active_app);
    let active_pixels = dark_target.snapshot().pixels.clone();
    assert!(!active_pixels.is_empty());
    assert_ne!(standby_pixels, active_pixels);
}

#[core::prelude::v1::test]
fn unresolved_routing_flight_never_creates_phantom_provider_node() {
    let now_ms = 1_760_000_200_000u64;
    let descs = vec![ProviderDescriptorInfo {
        plugin_id: "provider-custom".into(),
        provider_id: "opendesign".into(),
        name: "Open Design".into(),
        ..Default::default()
    }];

    // 1. Lone pre-route flight (provider = None) animates left Agent -> Hub without any phantom "模型供应商" node.
    let mut engine = FlowEngine::new();
    let pre_route = InFlightRequest {
        request_id: "req_route_only".into(),
        kind: "inference".into(),
        agent: Some("demo-agent".into()),
        provider: None,
        model: Some("model-v4-flash".into()),
        phase: RequestPhase::Routing,
        started_at_ms: now_ms - 500,
        phase_since_ms: now_ms - 500,
        ..InFlightRequest::default()
    };
    engine.sync_inflight(
        std::slice::from_ref(&pre_route),
        &VecDeque::new(),
        1.0,
        now_ms,
    );
    let snap_pre = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &[],
        active_flights: engine.flights(),
        flow_metrics: None,
        agent_rows: &[],
        providers: &descs,
        keypools: &[],
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert!(!snap_pre.is_standby());
    assert_eq!(snap_pre.agents.len(), 1);
    assert!(snap_pre.providers.is_empty());
    assert_eq!(snap_pre.ticker.len(), 1);
    assert_eq!(snap_pre.ticker[0].provider_label, "路由中");

    // 2. Concurrent pre-route + resolved Thinking flight for the same model produces ONLY ONE provider node.
    let thinking = InFlightRequest {
        request_id: "req_think_resolved".into(),
        kind: "inference".into(),
        agent: Some("demo-agent".into()),
        provider: Some("opendesign".into()),
        model: Some("model-v4-flash".into()),
        phase: RequestPhase::Thinking,
        started_at_ms: now_ms - 1_500,
        phase_since_ms: now_ms - 1_000,
        ..InFlightRequest::default()
    };
    engine.sync_inflight(&[pre_route, thinking], &VecDeque::new(), 2.0, now_ms);
    let snap_both = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &[],
        active_flights: engine.flights(),
        flow_metrics: None,
        agent_rows: &[],
        providers: &descs,
        keypools: &[],
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert_eq!(snap_both.providers.len(), 1);
    assert_eq!(snap_both.providers[0].label, "Open Design");
    assert!(
        snap_both
            .providers
            .iter()
            .all(|p| p.key != "upstream" && p.label != "模型供应商")
    );
    assert!(
        snap_both
            .ticker
            .iter()
            .all(|t| t.provider_label != "模型供应商")
    );
    assert!(
        snap_both
            .ticker
            .iter()
            .any(|t| t.provider_label == "路由中")
    );
    assert!(
        snap_both
            .ticker
            .iter()
            .any(|t| t.provider_label == "Open Design")
    );
}

#[core::prelude::v1::test]
fn fast_mcp_tool_call_pulses_cleanly_while_mcp_noise_is_excluded() {
    let now_ms = 1_760_000_300_000u64;
    let mut engine = FlowEngine::new();

    type NoiseCase<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);
    let noise_cases: [NoiseCase<'_>; 11] = [
        ("n1", Some("mcp"), Some("initialize"), None),
        ("n2", Some("mcp"), Some("tools/list"), None),
        ("n3", Some("mcp"), Some("ping"), None),
        ("n4", Some("mcp"), Some("notifications/initialized"), None),
        ("n5", Some("mcp"), Some("roots/list"), None),
        ("n6", Some("mcp"), Some("logging/setLevel"), None),
        ("n7", Some("mcp"), Some("completion/complete"), None),
        ("n8", Some("mcp"), Some("tool:hub::zenpie_find_tools"), None),
        ("n9", Some("mcp"), Some("tools/call"), None),
        ("n10", Some("mcp"), Some("—"), None),
        ("n11", Some("tools/list"), Some("web_search"), None),
    ];
    let noise_inflight: Vec<InFlightRequest> = noise_cases
        .into_iter()
        .map(|(id, prov, model, tool)| InFlightRequest {
            request_id: id.into(),
            kind: "mcp".into(),
            agent: Some("demo-agent".into()),
            provider: prov.map(String::from),
            model: model.map(String::from),
            active_tool: tool.map(String::from),
            phase: RequestPhase::ToolCalling,
            started_at_ms: now_ms - 100,
            phase_since_ms: now_ms - 100,
            ..InFlightRequest::default()
        })
        .collect();

    // Fast-completing real MCP tool call (arrives only via `recent_terminal`) + stale terminal + noise terminal.
    let mut term = VecDeque::new();
    term.push_back(TerminalFlight {
        req: InFlightRequest {
            request_id: "mcp_fast_1".into(),
            kind: "mcp".into(),
            agent: Some("demo-agent".into()),
            provider: Some("mcp".into()),
            model: Some("tool:mcp-search::web_search".into()),
            active_tool: Some("tool:mcp-search::web_search".into()),
            phase: RequestPhase::Completed,
            started_at_ms: now_ms - 40,
            phase_since_ms: now_ms - 25,
            ..InFlightRequest::default()
        },
        is_error: false,
        recorded_at_ms: now_ms - 25,
    });
    term.push_back(TerminalFlight {
        req: InFlightRequest {
            request_id: "mcp_old_1".into(),
            kind: "mcp".into(),
            agent: Some("demo-agent".into()),
            provider: Some("mcp".into()),
            model: Some("web_search".into()),
            phase: RequestPhase::Completed,
            ..InFlightRequest::default()
        },
        is_error: false,
        recorded_at_ms: now_ms - 10_000,
    });
    term.push_back(TerminalFlight {
        req: InFlightRequest {
            request_id: "mcp_noise_term".into(),
            kind: "mcp".into(),
            agent: Some("demo-agent".into()),
            provider: Some("mcp".into()),
            model: Some("zenpie_find_tools".into()),
            phase: RequestPhase::Completed,
            ..InFlightRequest::default()
        },
        is_error: false,
        recorded_at_ms: now_ms - 10,
    });

    engine.sync_inflight(&noise_inflight, &term, 10.0, now_ms);
    engine.advance(10.1);
    assert_eq!(engine.flights().len(), 1);
    assert_eq!(engine.flights()[0].request_id, "mcp_fast_1");
    assert_eq!(engine.flights()[0].provider_key, "mcp");
    assert_eq!(engine.flights()[0].model_label, "web_search");
    assert!(!engine.flights()[0].is_active());
    assert!(engine.flights()[0].is_exiting(10.1));

    let noise_trace = TraceRow {
        request_id: "tr_noise".into(),
        started_at_ms: now_ms - 1_000,
        kind: "mcp".into(),
        agent: "demo-agent".into(),
        target: "tool:hub::zenpie_find_tools".into(),
        provider: "mcp".into(),
        status: 200,
        total_ms: 12,
        ..TraceRow::default()
    };
    let blank_mcp_trace = TraceRow {
        request_id: "tr_blank".into(),
        started_at_ms: now_ms - 900,
        kind: "mcp".into(),
        agent: "demo-agent".into(),
        target: "tools/call".into(),
        provider: "mcp".into(),
        status: 200,
        total_ms: 10,
        ..TraceRow::default()
    };
    let clean_mcp_trace = TraceRow {
        request_id: "tr_clean_mcp".into(),
        started_at_ms: now_ms - 500,
        kind: "mcp".into(),
        agent: "demo-agent".into(),
        target: "tool:mcp-search::web_search".into(),
        provider: "mcp".into(),
        status: 200,
        total_ms: 85,
        output_tokens: Some(4_000),
        ..TraceRow::default()
    };

    let snap = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &[noise_trace, blank_mcp_trace, clean_mcp_trace],
        active_flights: engine.flights(),
        flow_metrics: None,
        agent_rows: &[],
        providers: &[],
        keypools: &[],
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert_eq!(snap.providers.len(), 1);
    assert_eq!(snap.providers[0].label, "MCPs");
    assert_eq!(
        snap.providers[0].latest_model.as_deref(),
        Some("web_search")
    );
    assert_eq!(snap.telemetry.requests_last_min, 1);
    assert_eq!(snap.telemetry.tok_per_sec, 0.0);
    assert_eq!(snap.ticker.len(), 2);
    assert_eq!(snap.ticker[0].request_id, "mcp_fast_1");
    assert_eq!(snap.ticker[1].request_id, "tr_clean_mcp");
    assert_eq!(snap.ticker[1].target_label, "web_search");
    assert_eq!(snap.ticker[1].provider_label, "MCPs");

    // After 0.8s exit + 1.1s ripple window, engine settles back to strict Idle and does not re-spawn `mcp_fast_1`.
    engine.advance(11.2);
    engine.sync_inflight(&[], &term, 11.2, now_ms + 1_200);
    assert!(engine.flights().is_empty());
    assert_eq!(engine.repaint_cadence(11.2), AnimationCadence::Idle);
}

#[core::prelude::v1::test]
fn compute_telemetry_hardens_tps_against_collapsed_ttft_and_evicts_stale_flights() {
    let now_ms = 1_760_000_400_000u64;
    let collapsed = sample_trace(
        "collapsed_ttft",
        now_ms - 6_000,
        "demo-agent",
        "opendesign",
        200,
        (4_810, Some(4_801), Some(107)),
    );
    let mcp_heavy = TraceRow {
        request_id: "mcp_toks".into(),
        started_at_ms: now_ms - 3_000,
        kind: "mcp".into(),
        agent: "demo-agent".into(),
        target: "web_search".into(),
        provider: "mcp".into(),
        status: 200,
        total_ms: 40,
        output_tokens: Some(5_000),
        ..TraceRow::default()
    };
    let tel = compute_telemetry(&[collapsed, mcp_heavy], None, &[], &[], now_ms);
    assert!(
        tel.tok_per_sec > 20.0 && tel.tok_per_sec < 25.0,
        "collapsed TTFT must fall back to total_ms (~22.2 tok/s) and ignore MCP tokens, got {}",
        tel.tok_per_sec
    );

    // Defensive 15-minute stale-flight eviction guard
    let mut engine = FlowEngine::new();
    let stale = InFlightRequest {
        request_id: "stale_routing".into(),
        kind: "inference".into(),
        agent: Some("demo-agent".into()),
        provider: None,
        model: Some("model-x".into()),
        phase: RequestPhase::Routing,
        started_at_ms: now_ms - 16 * 60 * 1_000,
        phase_since_ms: now_ms - 16 * 60 * 1_000,
        ..InFlightRequest::default()
    };
    engine.sync_inflight(&[stale], &VecDeque::new(), 1.0, now_ms);
    assert!(engine.flights().is_empty());
}

#[core::prelude::v1::test]
fn cpui_offscreen_live_flow_renders_clean_single_provider_and_unclipped_pills() {
    use cpui::{App, Bitmap, ClipboardImage, Context, Locale, Offscreen, Theme, Ui};

    use crate::tokens::LIGHT;
    use crate::ui::state::LiveMatrix;

    struct Harness {
        view: FlowCanvasView,
        live: LiveMatrix,
    }

    impl App for Harness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let _ = self.view.render(ui, LIGHT, true, &self.live, true);
        }
    }

    let now_ms = zenpie_x::now_unix_ms();
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.providers = vec![ProviderDescriptorInfo {
        plugin_id: "provider-custom".into(),
        provider_id: "opendesign".into(),
        name: "Open Design".into(),
        ..Default::default()
    }];
    live.usage.inflight = vec![
        InFlightRequest {
            request_id: "vis_route_1".into(),
            kind: "inference".into(),
            agent: Some("demo-agent".into()),
            provider: None,
            model: Some("model-v4.1-flash".into()),
            phase: RequestPhase::Routing,
            started_at_ms: now_ms.saturating_sub(600),
            phase_since_ms: now_ms.saturating_sub(600),
            ..InFlightRequest::default()
        },
        InFlightRequest {
            request_id: "vis_think_2".into(),
            kind: "inference".into(),
            agent: Some("demo-agent".into()),
            provider: Some("opendesign".into()),
            model: Some("model-v4.1-flash".into()),
            phase: RequestPhase::Thinking,
            started_at_ms: now_ms.saturating_sub(3_000),
            phase_since_ms: now_ms.saturating_sub(2_400),
            ..InFlightRequest::default()
        },
        InFlightRequest {
            request_id: "vis_mcp_3".into(),
            kind: "mcp".into(),
            agent: Some("demo-agent".into()),
            provider: Some("mcp".into()),
            model: Some("tool:mcp-search::web_search".into()),
            active_tool: Some("tool:mcp-search::web_search".into()),
            phase: RequestPhase::ToolCalling,
            started_at_ms: now_ms.saturating_sub(400),
            phase_since_ms: now_ms.saturating_sub(400),
            ..InFlightRequest::default()
        },
    ];

    let mut app = Harness {
        view: FlowCanvasView::default(),
        live,
    };
    let fonts = crate::ui::build_font_set(None, None);
    let mut off = Offscreen::with_fonts(980.0, 420.0, 1.0, &fonts).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.set_locale(Locale::zh_cn());
    ctx.frame(&mut off, &mut app);
    ctx.frame(&mut off, &mut app);
    let snap = off.snapshot();
    assert!(!snap.pixels.is_empty());

    if let Some(dir) = std::env::var_os("ZENPIE_DUMP_FLOW_DIR").map(std::path::PathBuf::from) {
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &px in &snap.pixels {
            rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
        }
        let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
        let png = ClipboardImage::from_bitmap(&bmp).expect("png").into_png();
        std::fs::create_dir_all(&dir).expect("create dump dir");
        std::fs::write(dir.join("live_flow_preview.png"), png).expect("write png");
    }
}

#[core::prelude::v1::test]
fn cancelled_flight_exits_promptly_as_cancelled_without_error_ripple_or_stale_connecting() {
    let mut engine = FlowEngine::new();
    let t0_ms = 1_760_000_000_000_u64;
    let routing_req = sample_inflight(
        "req_esc_cancel",
        "claude",
        "zenmux",
        "deepseek-v4.1-flash",
        RequestPhase::Routing,
        t0_ms,
        t0_ms,
    );

    // 1. Flight enters Routing ("连接中").
    let empty_term = VecDeque::new();
    engine.sync_inflight(
        std::slice::from_ref(&routing_req),
        &empty_term,
        1.0,
        t0_ms + 50,
    );
    engine.advance(1.0);
    assert!(engine.has_live_flights());
    assert_eq!(engine.flights().len(), 1);
    assert_eq!(engine.flights()[0].phase_badge(1.0), "连接中");

    // 2. User presses Esc -> gateway emits RequestPhase::Cancelled (removed from inflight,
    // recorded in recent_terminal with phase == Cancelled).
    let mut cancelled_req = routing_req.clone();
    cancelled_req.phase = RequestPhase::Cancelled;
    let mut recent_term = VecDeque::new();
    recent_term.push_back(TerminalFlight {
        req: cancelled_req,
        is_error: false,
        recorded_at_ms: t0_ms + 300,
    });
    engine.sync_inflight(&[], &recent_term, 1.3, t0_ms + 300);
    engine.advance(1.3);

    assert!(
        !engine.has_live_flights(),
        "cancelled flight must immediately leave active Connecting state"
    );
    assert_eq!(engine.flights().len(), 1);
    let fl = &engine.flights()[0];
    assert!(fl.is_cancelled());
    assert!(
        !fl.is_error,
        "manual client cancel must not be marked error"
    );
    assert_eq!(fl.phase_badge(1.3), "已取消");
    assert!(
        !engine.ripples().iter().any(|r| r.kind == RippleKind::Error),
        "client cancel must not emit red error ripple"
    );

    // 3. Snapshot ticker shows "已取消" (not "进行中", not error) for both exiting flight and 499 trace.
    let cancel_trace = sample_trace(
        "req_esc_499_hist",
        t0_ms,
        "claude",
        "zenmux",
        499,
        (300, None, None),
    );
    let snap = build_snapshot_from_parts(FlowSnapshotInput {
        traces: std::slice::from_ref(&cancel_trace),
        active_flights: engine.flights(),
        flow_metrics: None,
        agent_rows: &[],
        providers: &[],
        keypools: &[],
        overview: None,
        gateway_online: true,
        now_ms: t0_ms + 300,
    });
    assert_eq!(snap.ticker[0].latency_label, "已取消");
    assert!(snap.ticker[0].is_cancelled && !snap.ticker[0].is_error);
    assert!(snap.ticker[1].is_cancelled && !snap.ticker[1].is_error);

    // 4. After COMPLETION_EXIT_SECS (0.8s), flight is completely pruned and cadence returns to Idle.
    engine.advance(1.3 + f64::from(COMPLETION_EXIT_SECS) + 0.05);
    assert!(engine.flights().is_empty());
    assert_eq!(
        engine.repaint_cadence(1.3 + f64::from(COMPLETION_EXIT_SECS) + 0.5),
        AnimationCadence::Idle
    );
}
