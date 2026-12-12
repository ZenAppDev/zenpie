//! Minimalist ZenPie signal topology scene painting (Layers 1–3): soft ambient depth,
//! whisper-thin concentric architectural rings, standby guide rails, and active/10s-retained
//! cubic Bezier signal conduits rendered via CPUI [`Painter`].

use std::collections::BTreeMap;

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
            "等待实时请求 · 触发流转后保留展示 10 秒",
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

    let agent_port_map: BTreeMap<&str, Vec2> = layout
        .agents
        .iter()
        .map(|n| (n.key.as_str(), n.port))
        .collect();
    let provider_port_map: BTreeMap<&str, Vec2> = layout
        .providers
        .iter()
        .map(|n| (n.key.as_str(), n.port))
        .collect();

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
        let is_retained = flight.retention_remaining_secs(now_secs).is_some();

        if let Some(&agent_pt) = agent_port_map.get(flight.agent_key.as_str()) {
            let in_curve = CubicBezier::agent_to_hub(agent_pt, layout.ingress);
            if flight.is_error {
                let err_int = flight.ingress_intensity(now_secs);
                if err_int > 0.01 {
                    paint_bezier_stroke(
                        painter,
                        in_curve,
                        5.2,
                        signal.error_halo.alpha(0.14 * err_int),
                        None,
                    );
                    paint_bezier_stroke(
                        painter,
                        in_curve,
                        1.75,
                        signal.error_line.alpha(0.80 * err_int),
                        Some(&dash_error),
                    );
                }
                if let Some(t) = flight.error_pulse_t(now_secs) {
                    paint_signal_pulse(
                        painter,
                        in_curve,
                        t,
                        FlowDirection::Forward,
                        signal.error(),
                    );
                } else if let Some(t) = flight.error_return_t(now_secs) {
                    paint_signal_pulse(
                        painter,
                        in_curve,
                        t,
                        FlowDirection::Reverse,
                        signal.error(),
                    );
                }
            } else {
                let out_int = flight.outbound_ingress_intensity(now_secs);
                let ret_int = flight.return_ingress_intensity(now_secs);
                let p1_t = flight.phase1_t(now_secs);
                let p4_t = flight.phase4_return_t(now_secs);

                if out_int > 0.01 {
                    paint_signal_rail(
                        painter,
                        in_curve,
                        (0.0, p1_t.unwrap_or(1.0)),
                        out_int,
                        false,
                        signal.outbound(),
                    );
                }
                if ret_int > 0.01 {
                    paint_signal_rail(
                        painter,
                        in_curve,
                        (p4_t.unwrap_or(0.0), 1.0),
                        ret_int,
                        is_retained,
                        signal.returning(),
                    );
                }
                if let Some(t) = p1_t {
                    paint_signal_pulse(
                        painter,
                        in_curve,
                        t,
                        FlowDirection::Forward,
                        signal.outbound(),
                    );
                } else if let Some(t) = p4_t {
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
            && let Some(&provider_pt) = provider_port_map.get(flight.provider_key.as_str())
        {
            let out_curve = CubicBezier::hub_to_provider(layout.egress, provider_pt);
            let out_int = flight.outbound_egress_intensity(now_secs);
            let ret_int = flight.return_egress_intensity(now_secs);
            let p2_t = flight.phase2_t(now_secs);
            let p3_t = flight.phase3_return_t(now_secs);

            if out_int > 0.01 {
                paint_signal_rail(
                    painter,
                    out_curve,
                    (0.0, p2_t.unwrap_or(1.0)),
                    out_int,
                    false,
                    signal.outbound(),
                );
            }
            if ret_int > 0.01 {
                paint_signal_rail(
                    painter,
                    out_curve,
                    (p3_t.unwrap_or(0.0), 1.0),
                    ret_int,
                    is_retained,
                    signal.returning(),
                );
            }
            if let Some(t) = p2_t {
                paint_signal_pulse(
                    painter,
                    out_curve,
                    t,
                    FlowDirection::Forward,
                    signal.outbound(),
                );
            } else if let Some(t) = p3_t {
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
