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
    term.push_back(("err_1".to_string(), true));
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
