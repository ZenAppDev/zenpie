use zenpie_api::{PoolKeyStatus, PoolStatus, ProviderDescriptorInfo, Status as GatewayStatus};

use super::engine::{
    AnimationCadence, FlightStage, FlowEngine, RippleKind, hub_charge_from_flights,
    socket_flashes_from_flights,
};
use super::snapshot::{
    FlowSnapshotInput, build_snapshot_from_parts, canonical_agent_key, compute_telemetry,
    format_duration_ms_compact, format_duration_ms_hud, friendly_agent_label,
    resolve_trace_model_label, resolve_trace_provider_key, short_model_label, trace_activity_at_ms,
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
fn telemetry_computes_real_tps_ttft_latency_and_key_ratios() {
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

    let idle_tel = compute_telemetry(&traces, None, &pools, &[], now_ms + 300_000);
    assert_eq!(idle_tel.tok_per_sec, 0.0);
    assert_eq!(idle_tel.lit_ticks, 0);
    assert_eq!(idle_tel.requests_last_min, 0);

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
fn snapshot_anchors_retention_on_completion_and_routes_model_backed_mcp_traces() {
    let now_ms = 1_760_000_100_000u64;

    assert_eq!(canonical_agent_key("OpenCode Adapter"), "opencode");
    assert_eq!(friendly_agent_label("OpenCode Adapter"), "OpenCode");
    assert_eq!(canonical_agent_key("Claude Code adapter"), "claude code");
    assert_eq!(friendly_agent_label("Claude Code adapter"), "Claude Code");
    assert_eq!(canonical_agent_key("agent-my-tool"), "my-tool");
    assert_eq!(friendly_agent_label("agent-my-tool"), "My Tool");

    // Regression: a 15-second request that finished 2 seconds ago MUST stay visible for 8s more!
    // Also verifies dynamic alias normalization from `agent_rows` ("Claude Code adapter" -> "claude").
    let long_req = sample_trace(
        "long_1",
        now_ms - 17_000,
        "Claude Code adapter",
        "anthropic",
        200,
        (15_000, Some(600), Some(420)),
    );
    assert_eq!(trace_activity_at_ms(&long_req), now_ms - 2_000);

    // Model-backed MCP tool (e.g. tools-media-gen) routes to its real upstream provider & model!
    let mut media_mcp = sample_trace(
        "mcp_media_1",
        now_ms - 4_000,
        "opencode",
        "zenmux-builder",
        200,
        (2_500, None, None),
    );
    media_mcp.kind = "mcp".into();
    media_mcp.target = "generate_image".into();
    media_mcp.actual_model = Some("google/gemini-nano-banana-3".into());
    assert_eq!(resolve_trace_provider_key(&media_mcp), "zenmux");
    assert_eq!(
        resolve_trace_model_label(&media_mcp).as_deref(),
        Some("gemini-nano-banana-3")
    );

    // Plain MCP server trace with internal `tool:` actual_model falls back cleanly to "mcp" & target
    let mut plain_mcp = sample_trace(
        "mcp_plain_1",
        now_ms - 1_000,
        "OpenCode Adapter",
        "mcp-hub",
        200,
        (18, None, None),
    );
    plain_mcp.kind = "mcp".into();
    plain_mcp.target = "context7/query-docs".into();
    plain_mcp.actual_model = Some("tool:tools-web-search::web_search".into());
    assert_eq!(resolve_trace_provider_key(&plain_mcp), "mcp");
    assert_eq!(
        resolve_trace_model_label(&plain_mcp).as_deref(),
        Some("query-docs")
    );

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

    // Idle standby check
    let standby = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &[],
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

    let traces = vec![plain_mcp, media_mcp, long_req];
    let snap = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &traces,
        active_flights: &[],
        agent_rows: &agent_rows,
        providers: &provider_descs,
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert!(!snap.is_standby());
    let prov_keys: Vec<&str> = snap.providers.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(prov_keys, vec!["anthropic", "mcp", "zenmux"]);
    let zenmux = snap
        .providers
        .iter()
        .find(|p| p.key == "zenmux")
        .expect("zenmux");
    assert_eq!(zenmux.healthy_keys, 2);
    assert_eq!(zenmux.total_keys, 3);
    assert_eq!(zenmux.latest_model.as_deref(), Some("gemini-nano-banana-3"));
    assert_eq!(
        snap.next_expiry_at_ms,
        Some((now_ms - 2_000) + LIVE_RETENTION_WINDOW_MS)
    );
    assert_eq!(
        short_model_label("anthropic/claude-sonnet-4").as_deref(),
        Some("claude-sonnet-4")
    );
    assert_eq!(format_duration_ms_compact(29), "29ms");
    assert_eq!(format_duration_ms_hud(1_450), "1.45 s");

    // Once LIVE_RETENTION_WINDOW_MS (10s) elapses after all completions, nodes return cleanly to standby.
    let expired = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &traces,
        active_flights: &[],
        agent_rows: &agent_rows,
        providers: &provider_descs,
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms: now_ms + LIVE_RETENTION_WINDOW_MS + 1_000,
    });
    assert!(expired.is_standby());
    assert!(expired.agents.is_empty());
    assert!(expired.providers.is_empty());
    assert_eq!(expired.next_expiry_at_ms, None);
}

#[core::prelude::v1::test]
fn flow_engine_holds_10s_after_completion_and_refreshes_on_streaming_update() {
    let now_ms = 1_760_000_100_000u64;
    let mut engine = FlowEngine::new();

    // Cold-open with an old trace -> stays strictly idle (0% CPU)
    let old = sample_trace(
        "old_req",
        now_ms - 600_000,
        "claude",
        "anthropic",
        200,
        (800, Some(90), Some(120)),
    );
    engine.ingest_traces(std::slice::from_ref(&old), 0.0, now_ms);
    engine.advance(0.0);
    assert!(!engine.has_active_transit(0.0));
    assert!(!engine.has_live_activity(0.0));
    assert_eq!(engine.repaint_cadence(0.0), AnimationCadence::Idle);
    assert_eq!(engine.halo_angle_deg(), 0.0);

    // Live request arrives at t = 1.0s
    let mut live_ok = sample_trace(
        "live_1",
        now_ms + 1_000,
        "opencode",
        "zenmux",
        200,
        (1_100, Some(42), Some(140)),
    );
    engine.ingest_traces(&[live_ok.clone(), old.clone()], 1.0, now_ms + 1_000);
    engine.advance(1.0);
    assert_eq!(engine.flights().len(), 1);
    assert_eq!(engine.repaint_cadence(1.0), AnimationCadence::ActiveTransit);

    // Phase 1 outbound (`Agent -> Hub`, 0..0.65s -> t = 1.40s)
    engine.advance(1.40);
    let f = &engine.flights()[0];
    assert!(f.phase1_t(1.40).is_some());
    assert!(f.is_outbound(1.40) && !f.is_returning(1.40));
    assert_eq!(f.stage(1.40), FlightStage::Active);
    assert!(engine.halo_angle_deg() > 0.0);
    assert!(engine.agent_state("opencode", 1.40).active_intensity > 0.5);

    // Phase 2 outbound (`Hub -> Provider`, 0.65..1.30s -> t = 1.95s) triggers Outbound ripple
    engine.advance(1.95);
    assert!(
        engine
            .ripples()
            .iter()
            .any(|r| r.kind == RippleKind::Outbound)
    );
    assert!(engine.flights()[0].phase2_t(1.95).is_some());
    assert!(engine.provider_state("zenmux", 1.95).active_intensity > 0.5);
    let (hub_out, _) = hub_charge_from_flights(engine.flights(), 1.95);
    assert!(hub_out > 0.0);

    // Provider dwell (`1.30..1.50s` -> t = 2.40s)
    engine.advance(2.40);
    assert!(engine.flights()[0].provider_dwell_t(2.40).is_some());

    // Phase 3 return (`1.50..2.15s` -> t = 2.80s)
    engine.advance(2.80);
    let f = &engine.flights()[0];
    assert!(f.phase3_return_t(2.80).is_some());
    assert!(f.is_returning(2.80));

    // Phase 4 return (`2.15..2.80s` -> t = 3.45s) triggers Return ripple
    engine.advance(3.45);
    assert!(
        engine
            .ripples()
            .iter()
            .any(|r| r.kind == RippleKind::Return)
    );
    assert!(engine.flights()[0].phase4_return_t(3.45).is_some());
    let flashes = socket_flashes_from_flights(engine.flights(), 3.45);
    assert!(flashes.ingress_return > 0.0);

    // Round trip ends at 1.0 + 2.80 = 3.80s; enters exact 10-second retention (`3.80..13.80s`).
    // At t = 5.80s (2s into retention -> 8s left): steady hold (opacity == 1.0, RetentionHold cadence).
    engine.advance(5.80);
    assert!(!engine.has_active_transit(5.80));
    assert!(engine.has_live_activity(5.80));
    assert_eq!(
        engine.repaint_cadence(5.80),
        AnimationCadence::RetentionHold
    );
    match engine.flights()[0].stage(5.80) {
        FlightStage::Retained {
            remaining_secs,
            opacity,
        } => {
            assert!((remaining_secs - 8.0).abs() < 0.05);
            assert!((opacity - 1.0).abs() < 1e-4);
        }
        other => panic!("expected steady Retained hold, got {other:?}"),
    }

    // Streaming completion arrives at t = 6.50s with updated tokens/duration -> refreshes 10s retention clock!
    live_ok.total_ms = 5_500;
    live_ok.output_tokens = Some(520);
    engine.ingest_traces(&[live_ok.clone(), old.clone()], 6.50, now_ms + 6_500);
    engine.advance(6.50);
    let refreshed_rem = engine.flights()[0]
        .retention_remaining_secs(6.50)
        .expect("refreshed retention");
    assert!(
        (refreshed_rem - FLOW_RETENTION_SECS).abs() < 0.05,
        "streaming completion should reset retention to 10s, got {refreshed_rem}"
    );

    // At t = 15.0s (8.5s after 6.50s refresh -> 1.5s left): inside final 3s fade (RetentionFade cadence)
    engine.advance(15.0);
    assert_eq!(
        engine.repaint_cadence(15.0),
        AnimationCadence::RetentionFade
    );
    let fade_op = engine.flights()[0].retention_opacity(15.0);
    assert!(fade_op > 0.05 && fade_op < 0.95);

    // After full 10s (`6.50 + 10.0 = 16.50s`) expires cleanly to Idle with zero flights and stopped halo
    engine.advance(16.60);
    assert!(!engine.has_live_activity(16.60));
    assert!(engine.flights().is_empty());
    assert_eq!(engine.repaint_cadence(16.60), AnimationCadence::Idle);
    let rested_angle = engine.halo_angle_deg();
    engine.advance(17.50);
    assert_eq!(engine.halo_angle_deg(), rested_angle);
}

#[core::prelude::v1::test]
fn cold_open_restores_recently_finished_trace_directly_into_retained_hold() {
    let now_ms = 1_760_000_100_000u64;
    let mut engine = FlowEngine::new();
    // Finished 5.2 seconds ago -> should open calmly in Retained state with ~4.8s left
    let finished_5s_ago = sample_trace(
        "cold_retained",
        now_ms - 6_200,
        "codex",
        "openai",
        200,
        (1_000, Some(200), Some(90)),
    );
    assert!(engine.ingest_traces(&[finished_5s_ago], 0.0, now_ms));
    engine.advance(0.0);
    assert_eq!(engine.flights().len(), 1);
    assert!(!engine.has_active_transit(0.0));
    assert_eq!(engine.repaint_cadence(0.0), AnimationCadence::RetentionHold);
    let rem = engine.flights()[0]
        .retention_remaining_secs(0.0)
        .expect("retained remaining");
    assert!((rem - 4.8).abs() < 0.1, "expected ~4.8s left, got {rem}");
}

#[core::prelude::v1::test]
fn error_flight_bounces_and_holds_10s_in_error_state() {
    let now_ms = 1_760_000_100_000u64;
    let mut engine = FlowEngine::new();
    engine.ingest_traces(&[], 0.0, now_ms);

    let err = sample_trace(
        "err_1",
        now_ms + 1_000,
        "codex",
        "openai",
        429,
        (180, None, None),
    );
    engine.ingest_traces(&[err], 1.0, now_ms + 1_000);
    engine.advance(1.30);
    assert!(engine.flights()[0].error_pulse_t(1.30).is_some());

    engine.advance(1.95);
    assert!(engine.ripples().iter().any(|r| r.kind == RippleKind::Error));
    assert!(engine.flights()[0].error_return_t(1.95).is_some());
    assert!(engine.agent_state("codex", 1.95).error_intensity > 0.7);

    // Retained after error transit (`1.0 + 1.40 = 2.40s` -> until `12.40s`)
    engine.advance(5.0);
    assert!(engine.flights()[0].retention_remaining_secs(5.0).is_some());
    assert!(engine.agent_state("codex", 5.0).error_intensity > 0.5);

    engine.advance(12.6);
    assert!(engine.flights().is_empty());
    assert_eq!(engine.repaint_cadence(12.6), AnimationCadence::Idle);
}

#[core::prelude::v1::test]
fn cpui_offscreen_flow_canvas_renders_standby_and_active_retained_flights() {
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

    // 2. Active + 10s-retained + error flights on dark canvas produce distinct non-blank pixels
    let (mut live_active, _rx2) = LiveMatrix::new_for_test();
    live_active.traces = vec![
        sample_trace(
            "off_ok_1",
            now_ms.saturating_sub(1_200),
            "claude",
            "zenmux",
            200,
            (820, Some(120), Some(160)),
        ),
        sample_trace(
            "off_ret_2",
            now_ms.saturating_sub(5_500),
            "opencode",
            "anthropic",
            200,
            (900, Some(150), Some(210)),
        ),
        sample_trace(
            "off_err_3",
            now_ms.saturating_sub(350),
            "codex",
            "openai",
            429,
            (180, None, None),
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
