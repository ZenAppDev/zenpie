//! Phase 0 CPUI scene painting (orbits & conduits) for `ui/flow_canvas`.
//!
//! Phase 1 (`cpui-overview-usage`) will expand full layered neon effects from
//! `git show main:crates/zenpie-desktop/src/ui/flow_canvas/scene.rs`.

use cpui::{Font, Painter};

use super::engine::{FlowDirection, FlowFlight, HubRipple};
use super::paint::{paint_bezier_stroke, paint_disc, paint_ellipse};
use super::scene_nodes::paint_hub_and_nodes;
use super::snapshot::{
    FlowSnapshot, format_duration_ms_compact, format_duration_ms_hud, lit_tick_count,
    meter_fill_ratio,
};
use super::{
    CubicBezier, FlowLayout, HoverTarget, METER_TICK_COUNT, TiltedEllipse, ease_in_out_cubic,
    ease_out_cubic,
};
use crate::tokens::Palette;
use crate::ui::components::c;

pub(super) struct FlowSceneArgs<'a> {
    pub(super) palette: Palette,
    pub(super) snapshot: &'a FlowSnapshot,
    pub(super) layout: &'a FlowLayout,
    pub(super) flights: &'a [FlowFlight],
    pub(super) ripples: &'a [HubRipple],
    pub(super) bezel_angle_deg: f32,
    pub(super) now_secs: f64,
    pub(super) hovered: Option<&'a HoverTarget>,
}

/// Paint the CPUI flow canvas scene (orbits, conduits, flights, hub, nodes, and telemetry HUD).
pub(super) fn paint_scene(scene: &FlowSceneArgs<'_>, painter: &mut Painter<'_>) {
    let (w, h) = painter.size();
    if w < 100.0 || h < 80.0 {
        return;
    }

    let p = scene.palette;
    let layout = scene.layout;
    let accent = c(p.accent);
    let ok = c(p.ok);
    let err = c(p.error);
    let guide = c(p.text_tertiary).alpha(0.18);

    let orbit = TiltedEllipse {
        center: layout.hub_center,
        rx: (w * 0.32).max(120.0),
        ry: (h * 0.34).max(70.0),
        tilt_rad: -0.08,
    };
    paint_ellipse(painter, &orbit, 48, 1.0, guide);

    for node in &layout.agents {
        let curve = CubicBezier::agent_to_hub(node.center, layout.ingress);
        paint_bezier_stroke(painter, &curve, 1.4, guide);
    }
    for node in &layout.providers {
        let curve = CubicBezier::hub_to_provider(layout.egress, node.center);
        paint_bezier_stroke(painter, &curve, 1.4, guide);
    }

    for flight in scene.flights {
        let _ = (
            flight.lifetime_secs(),
            flight.age(scene.now_secs),
            flight.is_outbound(scene.now_secs),
            flight.is_returning(scene.now_secs),
            flight.ingress_intensity(scene.now_secs),
            flight.egress_intensity(scene.now_secs),
            flight.agent_pulse_t(scene.now_secs),
            flight.agent_return_pulse_t(scene.now_secs),
            flight.provider_pulse_t(scene.now_secs),
            flight.provider_dwell_t(scene.now_secs),
            flight.error_pulse_t(scene.now_secs),
            flight.error_return_t(scene.now_secs),
        );
        let color = if flight.is_error {
            err
        } else {
            let dir = if flight.is_returning(scene.now_secs) {
                FlowDirection::Reverse
            } else {
                FlowDirection::Forward
            };
            match dir {
                FlowDirection::Forward => accent,
                FlowDirection::Reverse => ok,
            }
        };
        if let Some(t) = flight.phase1_t(scene.now_secs)
            && let Some(agent) = layout.agents.iter().find(|n| n.key == flight.agent_key)
        {
            let curve = CubicBezier::agent_to_hub(agent.center, layout.ingress);
            let pts = curve.sample_range(0.0, ease_in_out_cubic(t), 8);
            if let Some(&head) = pts.last() {
                paint_disc(painter, head, 3.0, color);
            }
        }
        if let Some(t) = flight.phase2_t(scene.now_secs)
            && let Some(prov) = layout.providers.iter().find(|n| n.key == flight.provider_key)
        {
            let curve = CubicBezier::hub_to_provider(layout.egress, prov.center);
            let head = curve.point_at(ease_in_out_cubic(t));
            paint_disc(painter, head, 3.0, accent);
        }
        if let Some(t) = flight.phase3_return_t(scene.now_secs)
            && let Some(prov) = layout.providers.iter().find(|n| n.key == flight.provider_key)
        {
            let curve = CubicBezier::hub_to_provider(layout.egress, prov.center);
            let head = curve.point_at(1.0 - ease_out_cubic(t));
            paint_disc(painter, head, 2.5, color);
        }
        if let Some(t) = flight.phase4_return_t(scene.now_secs)
            && let Some(agent) = layout.agents.iter().find(|n| n.key == flight.agent_key)
        {
            let curve = CubicBezier::agent_to_hub(agent.center, layout.ingress);
            let head = curve.point_at(1.0 - ease_out_cubic(t));
            paint_disc(painter, head, 2.5, color);
        }
    }

    paint_hub_and_nodes(scene, painter);

    let telemetry = &scene.snapshot.telemetry;
    let lit = lit_tick_count(telemetry.tok_per_sec, METER_TICK_COUNT);
    let fill = meter_fill_ratio(telemetry.tok_per_sec);
    let latency = telemetry
        .ttft_ms
        .map(format_duration_ms_hud)
        .unwrap_or_else(|| "—".to_string());
    let standby = if scene.snapshot.is_standby() {
        "待命"
    } else {
        "活跃"
    };
    let hud = format!(
        "{standby} · {:.1} tok/s ({lit}/{METER_TICK_COUNT}, {:.0}%) · 均耗 {latency}",
        telemetry.tok_per_sec,
        fill * 100.0
    );
    painter.text(Font::mono(11.0), (14.0, 12.0), hud, c(p.text_secondary));

    if let Some(item) = scene.snapshot.ticker.first() {
        let _ = format_duration_ms_compact(telemetry.ttft_ms.unwrap_or(0));
        let line = format!(
            "{} -> {} · {}",
            item.agent_label, item.target_label, item.latency_label
        );
        painter.text(
            Font::mono(11.0),
            (14.0, h - 22.0),
            line,
            c(p.text_tertiary),
        );
    }
}
