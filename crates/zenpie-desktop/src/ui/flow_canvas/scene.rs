//! Minimalist ZenPie signal topology scene painting (Layers 1–3): soft ambient depth,
//! whisper-thin concentric architectural rings, standby guide rails, and active/10s-retained
//! cubic Bezier signal conduits rendered via CPUI [`Painter`].

use cpui::Painter;

use super::engine::{FlowDirection, FlowFlight, HubRipple};
use super::paint::{
    CanvasAlign, CanvasLabelStyle, SignalPalette, paint_bezier_stroke, paint_canvas_label,
    paint_circle_stroke, paint_radial_glow, paint_signal_pulse, paint_signal_rail,
};
use super::scene_nodes::paint_hub_and_nodes;
use super::snapshot::FlowSnapshot;
use super::{CubicBezier, FlowLayout, HoverTarget, Vec2};
use crate::tokens::Palette;
use crate::ui::components::{c, weight};

/// Immutable frame inputs passed into [`paint_scene`].
pub(super) struct FlowSceneArgs<'a> {
    pub(super) palette: Palette,
    pub(super) snapshot: &'a FlowSnapshot,
    pub(super) layout: &'a FlowLayout,
    pub(super) flights: &'a [FlowFlight],
    pub(super) ripples: &'a [HubRipple],
    pub(super) halo_angle_deg: f32,
    pub(super) now_secs: f64,
    pub(super) hovered: Option<&'a HoverTarget>,
}

/// Paint the modern minimalist signal topology stage onto `painter`.
pub(super) fn paint_scene(scene: &FlowSceneArgs<'_>, painter: &mut Painter<'_>) {
    let (w, h) = painter.size();
    if w < 100.0 || h < 80.0 {
        return;
    }

    let p = scene.palette;
    let dark = p.is_dark();
    let ink = c(p.text_primary);
    let muted_ink = c(p.text_tertiary());
    let signal = SignalPalette::for_theme(p);
    let layout = scene.layout;
    let snapshot = scene.snapshot;
    let is_standby = snapshot.is_standby();

    // -------------------------------------------------- Layer 1: Calm Ambient Depth & Precision Rings
    let ambient_tint = if !snapshot.gateway_online {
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
        ambient_tint,
    );

    // Two whisper-thin concentric architectural rings (clean & centered; zero astrolabe clutter)
    let ring_alpha = if dark { 0.075 } else { 0.065 };
    paint_circle_stroke(
        painter,
        layout.hub_center,
        layout.halo_radius,
        1.0,
        ink.alpha(ring_alpha),
        None,
    );
    let outer_ring_r = (layout.hub_radius * 2.15).min(h * 0.44);
    let outer_dash = [3.0_f32, 5.0];
    paint_circle_stroke(
        painter,
        layout.hub_center,
        outer_ring_r,
        0.9,
        ink.alpha(ring_alpha * 0.72),
        Some(&outer_dash),
    );

    // Subtle top lane captions (clear of pills and curves)
    let lane_label_style = CanvasLabelStyle {
        mono: false,
        size_px: 10.5,
        weight: weight(500),
        color: muted_ink.alpha(if dark { 0.68 } else { 0.72 }),
        align: CanvasAlign::Left,
        tabular: false,
    };
    let left_header_x = layout
        .agents
        .first()
        .map_or(layout.standby_agent_pill.0, |a| a.pill_bounds.0);
    paint_canvas_label(
        painter,
        Vec2::new(left_header_x + 2.0, 14.0),
        "AI 工具",
        lane_label_style,
    );
    let right_header_x = layout
        .providers
        .first()
        .map_or(layout.standby_provider_pill.2, |pr| pr.pill_bounds.2);
    paint_canvas_label(
        painter,
        Vec2::new(right_header_x - 2.0, 14.0),
        "模型供应商 / 工具",
        CanvasLabelStyle {
            align: CanvasAlign::Right,
            ..lane_label_style
        },
    );

    // -------------------------------------------------- Layer 2: Standby Guide Rails OR Active/Retained Conduits
    if is_standby {
        let guide_dash = [4.5_f32, 5.5];
        let guide_col = ink.alpha(if dark { 0.14 } else { 0.13 });
        let left_port = Vec2::new(layout.standby_agent_pill.2, layout.hub_center.y);
        let right_port = Vec2::new(layout.standby_provider_pill.0, layout.hub_center.y);
        let in_guide = CubicBezier::agent_to_hub(left_port, layout.ingress);
        let out_guide = CubicBezier::hub_to_provider(layout.egress, right_port);
        paint_bezier_stroke(painter, in_guide, 1.2, guide_col, Some(&guide_dash));
        paint_bezier_stroke(painter, out_guide, 1.2, guide_col, Some(&guide_dash));

        paint_canvas_label(
            painter,
            Vec2::new(
                layout.hub_center.x,
                (h - 14.0).max(layout.hub_center.y + layout.halo_radius + 16.0),
            ),
            "等待实时请求 · 发起对话或工具调用后实时呈现各阶段流转",
            CanvasLabelStyle {
                mono: false,
                size_px: 11.5,
                weight: weight(400),
                color: muted_ink.alpha(if dark { 0.78 } else { 0.76 }),
                align: CanvasAlign::Center,
                tabular: false,
            },
        );
    } else {
        paint_active_and_retained_conduits(scene, painter, &signal);
    }

    // -------------------------------------------------- Layer 3: Centered Hub & Pill Nodes
    paint_hub_and_nodes(scene, painter);
}

fn paint_active_and_retained_conduits(
    scene: &FlowSceneArgs<'_>,
    painter: &mut Painter<'_>,
    signal: &SignalPalette,
) {
    let p = scene.palette;
    let dark = p.is_dark();
    let ink = c(p.text_primary);
    let layout = scene.layout;
    let snapshot = scene.snapshot;

    let hovered_agent = match scene.hovered {
        Some(HoverTarget::Agent(k)) => Some(k.as_str()),
        _ => None,
    };
    let hovered_provider = match scene.hovered {
        Some(HoverTarget::Provider(k)) => Some(k.as_str()),
        _ => None,
    };
    let hover_active = scene.hovered.is_some();

    let base_alpha = if dark { 0.14 } else { 0.12 };
    let dimmed_alpha = base_alpha * 0.45;
    let hover_col = signal.outbound_line.alpha(if dark { 0.65 } else { 0.56 });

    for node in &layout.agents {
        let curve = CubicBezier::agent_to_hub(node.port, layout.ingress);
        let is_direct_hover = hovered_agent == Some(node.key.as_str())
            || matches!(scene.hovered, Some(HoverTarget::Hub))
            || hovered_provider.is_some_and(|pk| {
                snapshot
                    .recent_edges
                    .iter()
                    .any(|(ak, p)| ak == &node.key && p == pk)
            });
        if is_direct_hover {
            paint_bezier_stroke(
                painter,
                curve,
                5.0,
                signal.outbound_halo.alpha(if dark { 0.14 } else { 0.10 }),
                None,
            );
            paint_bezier_stroke(painter, curve, 1.7, hover_col, None);
        } else {
            let alpha = if hover_active {
                dimmed_alpha
            } else {
                base_alpha
            };
            paint_bezier_stroke(painter, curve, 1.25, ink.alpha(alpha), None);
        }
    }

    for node in &layout.providers {
        let curve = CubicBezier::hub_to_provider(layout.egress, node.port);
        let is_direct_hover = hovered_provider == Some(node.key.as_str())
            || matches!(scene.hovered, Some(HoverTarget::Hub))
            || hovered_agent.is_some_and(|ak| {
                snapshot
                    .recent_edges
                    .iter()
                    .any(|(a, pk)| a == ak && pk == &node.key)
            });
        if is_direct_hover {
            paint_bezier_stroke(
                painter,
                curve,
                5.0,
                signal.return_halo.alpha(if dark { 0.14 } else { 0.10 }),
                None,
            );
            paint_bezier_stroke(
                painter,
                curve,
                1.7,
                signal.return_line.alpha(if dark { 0.65 } else { 0.56 }),
                None,
            );
        } else {
            let alpha = if hover_active {
                dimmed_alpha
            } else {
                base_alpha
            };
            paint_bezier_stroke(painter, curve, 1.25, ink.alpha(alpha), None);
        }
    }

    let dash_error = [5.0_f32, 4.0];
    let now_secs = scene.now_secs;
    for flight in scene.flights {
        if !flight.is_alive(now_secs) {
            continue;
        }
        let op = flight.opacity(now_secs);
        let exiting = !flight.is_active();

        if let Some(agent_pt) = layout
            .agents
            .iter()
            .find(|n| n.key == flight.agent_key)
            .map(|n| n.port)
        {
            let in_curve = CubicBezier::agent_to_hub(agent_pt, layout.ingress);
            if flight.is_error {
                paint_bezier_stroke(
                    painter,
                    in_curve,
                    5.2,
                    signal.error_halo.alpha(0.14 * op),
                    None,
                );
                paint_bezier_stroke(
                    painter,
                    in_curve,
                    1.75,
                    signal.error_line.alpha(0.80 * op),
                    Some(&dash_error),
                );
            } else {
                let (style, intensity) = match flight.phase {
                    zenpie_api::RequestPhase::Answering | zenpie_api::RequestPhase::Completed => {
                        (signal.returning(), op)
                    }
                    zenpie_api::RequestPhase::Thinking => {
                        (signal.thinking(), 0.55 * flight.thinking_breath(now_secs))
                    }
                    zenpie_api::RequestPhase::ToolCalling => (signal.tool_calling(), 0.65 * op),
                    zenpie_api::RequestPhase::Cancelled => (signal.tool_calling(), 0.45 * op),
                    _ => (signal.outbound(), op),
                };
                paint_signal_rail(painter, in_curve, (0.0, 1.0), intensity, exiting, style);
                if let Some(t) = flight.routing_ingress_t(now_secs) {
                    paint_signal_pulse(
                        painter,
                        in_curve,
                        t,
                        FlowDirection::Forward,
                        signal.outbound(),
                    );
                } else if let Some(t) = flight.answering_ingress_t(now_secs) {
                    paint_signal_pulse(
                        painter,
                        in_curve,
                        t,
                        FlowDirection::Reverse,
                        signal.returning(),
                    );
                }
            }
        }

        if !flight.is_error
            && let Some(provider_pt) = layout
                .providers
                .iter()
                .find(|n| n.key == flight.provider_key)
                .map(|n| n.port)
        {
            let out_curve = CubicBezier::hub_to_provider(layout.egress, provider_pt);
            let (style, intensity) = match flight.phase {
                zenpie_api::RequestPhase::Thinking => {
                    (signal.thinking(), flight.thinking_breath(now_secs))
                }
                zenpie_api::RequestPhase::ToolCalling => (signal.tool_calling(), op),
                zenpie_api::RequestPhase::Cancelled => (signal.tool_calling(), 0.45 * op),
                zenpie_api::RequestPhase::Answering | zenpie_api::RequestPhase::Completed => {
                    (signal.returning(), op)
                }
                _ => (signal.outbound(), op),
            };
            paint_signal_rail(painter, out_curve, (0.0, 1.0), intensity, exiting, style);
            if let Some(t) = flight.routing_egress_t(now_secs) {
                paint_signal_pulse(
                    painter,
                    out_curve,
                    t,
                    FlowDirection::Forward,
                    signal.outbound(),
                );
            } else if let Some(t) = flight.tool_egress_t(now_secs) {
                paint_signal_pulse(
                    painter,
                    out_curve,
                    t,
                    FlowDirection::Forward,
                    signal.tool_calling(),
                );
            } else if let Some(t) = flight.answering_egress_t(now_secs) {
                paint_signal_pulse(
                    painter,
                    out_curve,
                    t,
                    FlowDirection::Reverse,
                    signal.returning(),
                );
            }
        }
    }
}
