use super::engine::{FlowDirection, FlowFlight, HubRipple, PulseLeg};
use super::paint::{
    CanvasAlign, CanvasLabelStyle, SignalChannelStyle, SignalPalette, paint_bezier_stroke,
    paint_canvas_label, paint_circle_stroke, paint_radial_glow, paint_signal_pulse,
    paint_signal_rail,
};
use super::scene_nodes::paint_hub_and_nodes;
use super::snapshot::FlowSnapshot;
use super::{CubicBezier, FlowLayout, HoverTarget, Vec2};
use crate::tokens::Palette;
use crate::ui::components::{c, weight};
use crate::ui::svg_icon::ParsedSvgIcon;
use cpui::{Color, Painter};
use std::sync::Arc;
use zenpie_api::RequestPhase;

pub struct NodeIconVisual {
    pub parsed: Option<Arc<ParsedSvgIcon>>,
    pub tint: Color,
    pub monogram: Option<char>,
}

pub struct FlowSceneArgs<'a> {
    pub palette: Palette,
    pub snapshot: &'a FlowSnapshot,
    pub layout: &'a FlowLayout,
    pub agent_icons: &'a [NodeIconVisual],
    pub provider_icons: &'a [NodeIconVisual],
    pub flights: &'a [FlowFlight],
    pub ripples: &'a [HubRipple],
    pub halo_angle_deg: f32,
    pub now_secs: f64,
    pub hovered: Option<&'a HoverTarget>,
}

pub fn paint_scene(scene: &FlowSceneArgs<'_>, painter: &mut Painter<'_>) {
    let (w, h) = painter.size();
    if w < 100.0 || h < 80.0 {
        return;
    }
    let p = scene.palette;
    let dark = p.is_dark();
    let ink = c(p.text_primary);
    let signal = SignalPalette::for_theme(p);
    let layout = scene.layout;
    let is_standby = scene.snapshot.is_standby();

    let ambient = if !scene.snapshot.gateway_online {
        signal.error_halo.alpha(if dark { 0.08 } else { 0.05 })
    } else if !is_standby {
        signal.outbound_halo.alpha(if dark { 0.11 } else { 0.055 })
    } else {
        c(p.accent).alpha(if dark { 0.06 } else { 0.035 })
    };
    paint_radial_glow(
        painter,
        layout.hub_center,
        (h * 0.62).min(w * 0.28),
        ambient,
    );

    let ring_a = if dark { 0.075 } else { 0.065 };
    paint_circle_stroke(
        painter,
        layout.hub_center,
        layout.halo_radius,
        1.0,
        ink.alpha(ring_a),
        None,
    );
    paint_circle_stroke(
        painter,
        layout.hub_center,
        (layout.hub_radius * 2.15).min(h * 0.44),
        0.9,
        ink.alpha(ring_a * 0.72),
        Some(&[3.0, 5.0]),
    );

    let lbl_st = CanvasLabelStyle {
        mono: false,
        size_px: 10.5,
        weight: weight(500),
        color: c(p.text_tertiary()).alpha(if dark { 0.68 } else { 0.72 }),
        align: CanvasAlign::Left,
        tabular: false,
    };
    if let Some(a) = layout.agents.first() {
        paint_canvas_label(
            painter,
            Vec2::new(a.pill_bounds.0 + 2.0, 14.0),
            "AI 工具",
            lbl_st,
        );
    }
    if let Some(pr) = layout.providers.first() {
        paint_canvas_label(
            painter,
            Vec2::new(pr.pill_bounds.2 - 2.0, 14.0),
            "模型供应商 / 工具",
            CanvasLabelStyle {
                align: CanvasAlign::Right,
                ..lbl_st
            },
        );
    }
    if !is_standby {
        paint_active_and_retained_conduits(scene, painter, &signal);
    }
    paint_hub_and_nodes(scene, painter);
}

fn pulse_style(signal: &SignalPalette, phase: RequestPhase) -> SignalChannelStyle {
    match phase {
        RequestPhase::Thinking => signal.thinking(),
        RequestPhase::ToolCalling | RequestPhase::Cancelled => signal.tool_calling(),
        RequestPhase::Answering | RequestPhase::Completed => signal.returning(),
        _ => signal.outbound(),
    }
}

fn rail_style(
    signal: &SignalPalette,
    flight: &FlowFlight,
    now_secs: f64,
    op: f32,
    is_ingress: bool,
) -> (SignalChannelStyle, f32) {
    match flight.phase {
        RequestPhase::Thinking => (
            signal.thinking(),
            if is_ingress { 0.55 } else { 1.0 } * flight.thinking_breath(now_secs),
        ),
        RequestPhase::ToolCalling => (
            signal.tool_calling(),
            if is_ingress { 0.65 } else { 1.0 } * op,
        ),
        RequestPhase::Cancelled => (signal.tool_calling(), 0.45 * op),
        RequestPhase::Answering | RequestPhase::Completed => (signal.returning(), op),
        _ => (signal.outbound(), op),
    }
}

pub fn paint_active_and_retained_conduits(
    scene: &FlowSceneArgs<'_>,
    painter: &mut Painter<'_>,
    signal: &SignalPalette,
) {
    let dark = scene.palette.is_dark();
    let ink = c(scene.palette.text_primary);
    let (layout, snapshot) = (scene.layout, scene.snapshot);
    let hov_a = match scene.hovered {
        Some(HoverTarget::Agent(k)) => Some(k.as_str()),
        _ => None,
    };
    let hov_p = match scene.hovered {
        Some(HoverTarget::Provider(k)) => Some(k.as_str()),
        _ => None,
    };
    let hov_hub = matches!(scene.hovered, Some(HoverTarget::Hub));
    let base_a = if dark { 0.14 } else { 0.12 };
    let idle_a = if scene.hovered.is_some() {
        base_a * 0.45
    } else {
        base_a
    };
    let hov_line_a = if dark { 0.65 } else { 0.56 };
    let hov_halo_a = if dark { 0.14 } else { 0.10 };

    let draw_base = |painter: &mut Painter<'_>,
                     curve: CubicBezier,
                     hovered: bool,
                     halo: cpui::Color,
                     line: cpui::Color| {
        if hovered {
            paint_bezier_stroke(painter, curve, 5.0, halo.alpha(hov_halo_a), None);
            paint_bezier_stroke(painter, curve, 1.7, line.alpha(hov_line_a), None);
        } else {
            paint_bezier_stroke(painter, curve, 1.25, ink.alpha(idle_a), None);
        }
    };
    for node in &layout.agents {
        let hovered = hov_a == Some(node.key.as_str())
            || hov_hub
            || hov_p.is_some_and(|pk| {
                snapshot
                    .recent_edges
                    .iter()
                    .any(|(a, p)| a == &node.key && p == pk)
            });
        draw_base(
            painter,
            CubicBezier::agent_to_hub(node.port, layout.ingress),
            hovered,
            signal.outbound_halo,
            signal.outbound_line,
        );
    }
    for node in &layout.providers {
        let hovered = hov_p == Some(node.key.as_str())
            || hov_hub
            || hov_a.is_some_and(|ak| {
                snapshot
                    .recent_edges
                    .iter()
                    .any(|(a, p)| a == ak && p == &node.key)
            });
        draw_base(
            painter,
            CubicBezier::hub_to_provider(layout.egress, node.port),
            hovered,
            signal.return_halo,
            signal.return_line,
        );
    }

    let now = scene.now_secs;
    for flight in scene.flights.iter().filter(|f| f.is_alive(now)) {
        let op = flight.opacity(now);
        let exiting = !flight.is_active();
        if let Some(pt) = layout
            .agents
            .iter()
            .find(|n| n.key == flight.agent_key)
            .map(|n| n.port)
        {
            let curve = CubicBezier::agent_to_hub(pt, layout.ingress);
            if flight.is_error {
                paint_bezier_stroke(
                    painter,
                    curve,
                    5.2,
                    signal.error_halo.alpha(0.14 * op),
                    None,
                );
                paint_bezier_stroke(
                    painter,
                    curve,
                    1.75,
                    signal.error_line.alpha(0.80 * op),
                    Some(&[5.0, 4.0]),
                );
            } else {
                let (st, intensity) = rail_style(signal, flight, now, op, true);
                paint_signal_rail(painter, curve, (0.0, 1.0), intensity, exiting, st);
                if let Some((leg, t)) = flight.pulse_leg(now) {
                    match leg {
                        PulseLeg::IngressOutbound => paint_signal_pulse(
                            painter,
                            curve,
                            t,
                            FlowDirection::Forward,
                            pulse_style(signal, flight.phase),
                        ),
                        PulseLeg::IngressReturn => paint_signal_pulse(
                            painter,
                            curve,
                            t,
                            FlowDirection::Reverse,
                            signal.returning(),
                        ),
                        _ => {}
                    }
                }
            }
        }
        if !flight.is_error
            && let Some(pt) = layout
                .providers
                .iter()
                .find(|n| n.key == flight.provider_key)
                .map(|n| n.port)
        {
            let curve = CubicBezier::hub_to_provider(layout.egress, pt);
            let (st, intensity) = rail_style(signal, flight, now, op, false);
            paint_signal_rail(painter, curve, (0.0, 1.0), intensity, exiting, st);
            if let Some((leg, t)) = flight.pulse_leg(now) {
                match leg {
                    PulseLeg::EgressOutbound => paint_signal_pulse(
                        painter,
                        curve,
                        t,
                        FlowDirection::Forward,
                        pulse_style(signal, flight.phase),
                    ),
                    PulseLeg::EgressReturn => paint_signal_pulse(
                        painter,
                        curve,
                        t,
                        FlowDirection::Reverse,
                        signal.returning(),
                    ),
                    _ => {}
                }
            }
        }
    }
}
