use std::f32::consts::PI;

use zenpie_api::{PoolKeyStatus, PoolStatus, ProviderDescriptorInfo, Status as GatewayStatus};

use super::engine::{FlowEngine, RippleKind, hub_charge_from_flights, socket_flashes_from_flights};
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

#[core::prelude::v1::test]
fn cubic_bezier_endpoints_tangents_and_sampling() {
    let agent = Vec2::new(220.0, 96.0);
    let ingress = Vec2::new(480.0, 156.0);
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

    let egress = Vec2::new(560.0, 156.0);
    let provider = Vec2::new(780.0, 210.0);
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
fn tilted_ellipse_points_maintain_radius_and_symmetry() {
    let ellipse = TiltedEllipse {
        center: Vec2::new(500.0, 160.0),
        rx: 200.0,
        ry: 90.0,
        tilt_rad: -0.12,
    };
    let a = ellipse.point_at(0.0);
    let b = ellipse.point_at(PI);
    assert!(((a.x + b.x) * 0.5 - ellipse.center.x).abs() < 1e-3);
    assert!(((a.y + b.y) * 0.5 - ellipse.center.y).abs() < 1e-3);
    assert!((a.dist(ellipse.center) - ellipse.rx).abs() < 1e-3);
}

#[core::prelude::v1::test]
fn orbital_layout_respects_bounds_and_hit_testing_across_viewports() {
    let agents: Vec<String> = ["claude", "codex", "opencode", "pi", "zed"]
        .into_iter()
        .map(String::from)
        .collect();
    let providers: Vec<String> = ["anthropic", "openai", "zenmux", "deepseek"]
        .into_iter()
        .map(String::from)
        .collect();

    for (w, h) in [(480.0_f32, 280.0_f32), (920.0, 312.0), (1440.0, 340.0)] {
        let layout = FlowLayout::compute(w, h, &agents, &providers);
        assert_eq!(layout.agents.len(), agents.len());
        assert_eq!(layout.providers.len(), providers.len());

        assert!(layout.ingress.x < layout.hub_center.x);
        assert!(layout.egress.x > layout.hub_center.x);

        for pair in layout.agents.windows(2) {
            assert!(pair[0].center.y < pair[1].center.y);
        }
        for a in &layout.agents {
            assert!(a.center.x > 0.0 && a.center.x < layout.ingress.x);
            assert!(a.center.y > 0.0 && a.center.y < h);
            assert_eq!(
                layout.hit_test(a.center),
                Some(HoverTarget::Agent(a.key.clone()))
            );
        }

        for pair in layout.providers.windows(2) {
            assert!(pair[0].center.y < pair[1].center.y);
        }
        for pr in &layout.providers {
            assert!(pr.center.x > layout.egress.x && pr.center.x < w);
            assert!(pr.center.y > 0.0 && pr.center.y < h);
            assert_eq!(
                layout.hit_test(pr.center),
                Some(HoverTarget::Provider(pr.key.clone()))
            );
        }

        assert_eq!(layout.hit_test(layout.hub_center), Some(HoverTarget::Hub));

        if w >= 860.0 {
            for a in &layout.agents {
                assert!(
                    a.center.x > 220.0,
                    "agent {} at x={} should clear top-left HUD at width={}",
                    a.key,
                    a.center.x,
                    w
                );
            }
        }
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

    let tel = compute_telemetry(&traces, None, &pools, now_ms);
    assert!((tel.tok_per_sec - 150.0).abs() < 1e-4);
    assert!(tel.meter_ratio > 0.7 && tel.meter_ratio < 0.95);
    assert!(tel.lit_ticks >= 16 && tel.lit_ticks <= METER_TICK_COUNT);
    assert_eq!(tel.ttft_ms, Some(100));
    assert!(tel.is_ttft);
    assert_eq!(tel.healthy_keys, 3);
    assert_eq!(tel.total_keys, 4);
    assert_eq!(tel.requests_last_min, 2);

    let idle_tel = compute_telemetry(&traces, None, &pools, now_ms + 300_000);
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
        active_plugins: 4,
        total_plugins: 4,
        agent_count: 3,
        pool_count: 2,
        key_count: 16,
        healthy_keys: 14,
    };
    let tel_with_ov = compute_telemetry(&traces, Some(&ov), &pools, now_ms);
    assert_eq!(tel_with_ov.healthy_keys, 14);
    assert_eq!(tel_with_ov.total_keys, 16);
}

#[core::prelude::v1::test]
fn snapshot_shows_only_observed_trace_nodes_and_clean_standby_when_idle() {
    let now_ms = 1_760_000_100_000u64;

    assert_eq!(canonical_agent_key("OpenCode Adapter"), "opencode");
    assert_eq!(friendly_agent_label("OpenCode Adapter"), "OpenCode");
    assert_eq!(canonical_agent_key("Claude Code adapter"), "claude");
    assert_eq!(friendly_agent_label("Claude Code adapter"), "Claude Code");
    assert_eq!(canonical_agent_key("My Custom Adapter"), "my custom");
    assert_eq!(friendly_agent_label("My Custom Adapter"), "My Custom");

    let standby_layout = FlowLayout::compute(920.0, 312.0, &[], &[]);
    assert!(standby_layout.agents.is_empty());
    assert!(standby_layout.providers.is_empty());
    assert_eq!(
        standby_layout.hit_test(standby_layout.hub_center),
        Some(HoverTarget::Hub)
    );

    let agent_rows = vec![
        LiveAgentRow {
            plugin_id: "agent-opencode".into(),
            name: "OpenCode Adapter".into(),
            version: "0.9".into(),
            active: true,
            detected: true,
            binary_path: None,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy::default(),
        },
        LiveAgentRow {
            plugin_id: "agent-zed".into(),
            name: "Zed Adapter".into(),
            version: "1.0".into(),
            active: true,
            detected: true,
            binary_path: None,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy::default(),
        },
        LiveAgentRow {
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
        },
    ];
    let pools = vec![
        PoolStatus {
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
    let provider_descs = vec![
        ProviderDescriptorInfo {
            plugin_id: "provider-std".into(),
            provider_id: "deepseek".into(),
            name: "DeepSeek".into(),
            ..Default::default()
        },
        ProviderDescriptorInfo {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            name: "OpenAI".into(),
            ..Default::default()
        },
    ];

    let empty_bare = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &[],
        active_flights: &[],
        agent_rows: &[],
        providers: &[],
        keypools: &[],
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert!(empty_bare.is_standby());
    assert!(empty_bare.agents.is_empty());
    assert!(empty_bare.providers.is_empty());
    assert_eq!(empty_bare.telemetry.tok_per_sec, 0.0);
    assert!(empty_bare.ticker.is_empty());

    let idle_populated = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &[],
        active_flights: &[],
        agent_rows: &agent_rows,
        providers: &provider_descs,
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms,
    });
    assert!(idle_populated.is_standby());
    assert!(idle_populated.agents.is_empty());
    assert!(idle_populated.providers.is_empty());
    assert_eq!(idle_populated.telemetry.healthy_keys, 3);
    assert_eq!(idle_populated.telemetry.total_keys, 4);

    let mut mcp_trace = sample_trace(
        "mcp_1",
        now_ms - 1_000,
        "OpenCode Adapter",
        "MCP",
        200,
        (18, None, None),
    );
    mcp_trace.kind = "mcp".into();
    mcp_trace.target = "context7".into();

    let traces = vec![
        mcp_trace,
        sample_trace(
            "inf_1",
            now_ms - 3_000,
            "claude",
            "zenmux-builder",
            200,
            (920, Some(120), Some(88)),
        ),
    ];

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
    let agent_labels: Vec<(&str, &str)> = snap
        .agents
        .iter()
        .map(|a| (a.key.as_str(), a.label.as_str()))
        .collect();
    assert_eq!(
        agent_labels,
        vec![("claude", "Claude Code"), ("opencode", "OpenCode")]
    );
    assert!(snap.agents.iter().all(|a| a.recent_requests > 0));

    let prov_keys: Vec<&str> = snap.providers.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(prov_keys, vec!["mcp", "zenmux"]);
    let zenmux = snap
        .providers
        .iter()
        .find(|p| p.key == "zenmux")
        .expect("zenmux provider");
    assert_eq!(zenmux.healthy_keys, 2);
    assert_eq!(zenmux.total_keys, 3);
    assert_eq!(zenmux.recent_requests, 1);
    assert_eq!(zenmux.latest_model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(
        short_model_label("anthropic/claude-sonnet-4").as_deref(),
        Some("claude-sonnet-4")
    );
    assert_eq!(short_model_label("   "), None);

    assert_eq!(snap.ticker.len(), 2);
    assert_eq!(snap.ticker[0].agent_label, "OpenCode");
    assert_eq!(snap.ticker[0].target_label, "context7");
    assert_eq!(format_duration_ms_compact(29), "29ms");
    assert_eq!(format_duration_ms_hud(29), "29 ms");
    assert_eq!(format_duration_ms_hud(1_450), "1.45 s");
    assert_eq!(
        snap.next_expiry_at_ms,
        Some((now_ms - 3_000) + LIVE_ACTIVE_WINDOW_MS)
    );

    // After LIVE_ACTIVE_WINDOW_MS passes with no active flights, orbital nodes cleanly clear back to standby.
    let expired_snap = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &traces,
        active_flights: &[],
        agent_rows: &agent_rows,
        providers: &provider_descs,
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms: now_ms + LIVE_ACTIVE_WINDOW_MS + 1_000,
    });
    assert!(expired_snap.is_standby());
    assert!(expired_snap.agents.is_empty());
    assert!(expired_snap.providers.is_empty());
    assert!(expired_snap.recent_edges.is_empty());
    assert_eq!(expired_snap.next_expiry_at_ms, None);

    // Historical old traces alone must not show nodes, while an active flight keeps its endpoints alive.
    let mut engine = FlowEngine::new();
    let _ = engine.ingest_traces(&traces, 0.0, now_ms);
    let _ = engine.ingest_traces(
        &[sample_trace(
            "live_flight_1",
            now_ms - 500,
            "pi",
            "zenmux-builder",
            200,
            (800, Some(100), Some(64)),
        )],
        1.0,
        now_ms + 1_000,
    );
    let with_flight = build_snapshot_from_parts(FlowSnapshotInput {
        traces: &traces,
        active_flights: engine.flights(),
        agent_rows: &agent_rows,
        providers: &provider_descs,
        keypools: &pools,
        overview: None,
        gateway_online: true,
        now_ms: now_ms + LIVE_ACTIVE_WINDOW_MS + 1_000,
    });
    assert!(!with_flight.is_standby());
    assert!(with_flight.agents.iter().any(|a| a.key == "pi"));
    assert!(with_flight.providers.iter().any(|p| p.key == "zenmux"));
}

#[core::prelude::v1::test]
fn flow_engine_lifecycle_covers_bidirectional_neon_round_trip_and_zero_idle_motion() {
    let now_ms = 1_760_000_100_000u64;
    let mut engine = FlowEngine::new();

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
    engine.advance(0.5);
    assert!(!engine.has_active_motion(0.5));
    assert!(engine.flights().is_empty());
    assert_eq!(engine.bezel_angle_deg(), 0.0);

    let live_ok = sample_trace(
        "live_1",
        now_ms + 1_000,
        "opencode",
        "zenmux",
        200,
        (1_100, Some(42), Some(140)),
    );
    engine.ingest_traces(&[live_ok.clone(), old.clone()], 1.0, now_ms + 1_000);
    engine.advance(1.0);
    assert!(engine.has_active_motion(1.0));
    assert_eq!(engine.flights().len(), 1);

    engine.advance(1.40);
    let f = &engine.flights()[0];
    let p1_early = f.phase1_t(1.25).expect("early phase1");
    let p1_mid = f.phase1_t(1.40).expect("mid phase1");
    assert!(p1_mid > p1_early);
    assert!(f.phase2_t(1.40).is_none());
    assert!(f.phase3_return_t(1.40).is_none());
    assert!(f.phase4_return_t(1.40).is_none());
    assert!(f.is_outbound(1.40) && !f.is_returning(1.40));
    assert!(engine.agent_state("opencode", 1.40).active_intensity > 0.5);
    assert!(engine.ripples().is_empty());
    assert!(engine.bezel_angle_deg() > 0.0);

    engine.advance(2.15);
    assert_eq!(engine.ripples().len(), 1);
    assert_eq!(engine.ripples()[0].kind, RippleKind::Outbound);
    let f = &engine.flights()[0];
    assert!(f.phase1_t(2.15).is_none());
    assert!(f.phase2_t(2.15).is_some());
    assert!(engine.provider_state("zenmux", 2.15).active_intensity > 0.5);
    let (in_flash, out_flash) = engine.socket_flashes(2.15);
    assert!(in_flash > 0.0 && out_flash > 0.0);
    let (hub_out, _) = hub_charge_from_flights(engine.flights(), 2.15);
    assert!(hub_out > 0.0);

    engine.advance(2.80);
    assert!(engine.flights()[0].provider_dwell_t(2.80).is_some());

    engine.advance(3.35);
    let f = &engine.flights()[0];
    let p3_early = f.phase3_return_t(3.15).expect("early phase3 return");
    let p3_late = f.phase3_return_t(3.55).expect("late phase3 return");
    assert!(p3_early > p3_late);
    assert!(f.is_returning(3.35) && !f.is_outbound(3.35));
    assert!(engine.provider_state("zenmux", 3.35).return_intensity > 0.7);

    engine.advance(4.15);
    assert!(
        engine
            .ripples()
            .iter()
            .any(|r| r.kind == RippleKind::Return)
    );
    let f = &engine.flights()[0];
    let p4_early = f.phase4_return_t(3.95).expect("early phase4 return");
    let p4_late = f.phase4_return_t(4.35).expect("late phase4 return");
    assert!(p4_early > p4_late);
    let (_, hub_ret) = hub_charge_from_flights(engine.flights(), 4.15);
    assert!(hub_ret > 0.0);
    let flashes = socket_flashes_from_flights(engine.flights(), 4.15);
    assert!(flashes.ingress_return > 0.0);
    assert!(engine.agent_state("opencode", 4.15).return_intensity > 0.5);

    engine.advance(4.70);
    assert!(
        engine
            .agent_state("opencode", 4.70)
            .return_pulse_progress
            .is_some()
    );

    let live_err = sample_trace(
        "live_err",
        now_ms + 5_000,
        "codex",
        "openai",
        429,
        (120, None, None),
    );
    engine.ingest_traces(&[live_err, live_ok, old], 5.0, now_ms + 5_000);
    engine.advance(5.35);
    let err_flight = engine
        .flights()
        .iter()
        .find(|f| f.request_id == "live_err")
        .expect("error flight");
    assert!(err_flight.error_pulse_t(5.35).is_some());
    engine.advance(6.15);
    assert!(engine.ripples().iter().any(|r| r.kind == RippleKind::Error));
    let err_flight = engine
        .flights()
        .iter()
        .find(|f| f.request_id == "live_err")
        .expect("error flight during bounce");
    assert!(err_flight.error_return_t(6.15).is_some());
    let err_st = engine.agent_state("codex", 6.15);
    assert!(err_st.error_intensity > 0.7);
    assert_eq!(err_st.active_intensity, 0.0);

    engine.advance(14.0);
    assert!(!engine.has_active_motion(14.0));
    assert!(engine.flights().is_empty());
    assert!(engine.ripples().is_empty());
    let rested_angle = engine.bezel_angle_deg();
    engine.advance(15.0);
    assert_eq!(engine.bezel_angle_deg(), rested_angle);
}

#[core::prelude::v1::test]
fn cpui_offscreen_flow_canvas_renders_standby_and_active_flights() {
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

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);

    // 1. Standby light render
    let (live_standby, _rx1) = LiveMatrix::new_for_test();
    let mut app = Harness {
        view: FlowCanvasView::default(),
        live: live_standby,
        palette: LIGHT,
    };
    let mut target = Offscreen::new(920.0, 320.0, 1.0).expect("offscreen light");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let standby_pixels = target.snapshot().pixels.clone();
    assert!(!standby_pixels.is_empty());

    // 2. Active outbound + error flights on dark canvas produce distinct non-blank pixels
    let (mut live_active, _rx2) = LiveMatrix::new_for_test();
    live_active.traces = vec![
        sample_trace(
            "off_ok_1",
            now_ms.saturating_sub(500),
            "claude",
            "zenmux",
            200,
            (920, Some(120), Some(160)),
        ),
        sample_trace(
            "off_err_2",
            now_ms.saturating_sub(250),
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
    let mut dark_target = Offscreen::new(920.0, 320.0, 1.0).expect("offscreen dark");
    let mut dark_ctx = Context::new(Theme::dark());
    dark_ctx.frame(&mut dark_target, &mut active_app);
    dark_ctx.frame(&mut dark_target, &mut active_app);
    let active_pixels = dark_target.snapshot().pixels.clone();
    assert!(!active_pixels.is_empty());
    assert_ne!(standby_pixels, active_pixels);
}
