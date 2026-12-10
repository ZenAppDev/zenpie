//! Orbital canvas scene painting (Layers 1–3): dot grid, tilted guide orbits, and Bezier neon conduits.

use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};

use gpui_kit::*;

use super::engine::{FlowDirection, FlowFlight, HubRipple};
use super::paint::{
    CanvasLabelStyle, NeonPalette, paint_bezier_stroke, paint_canvas_label, paint_disc,
    paint_neon_charged_rail, paint_neon_charging_beam,
};
use super::scene_nodes::paint_hub_and_nodes;
use super::snapshot::FlowSnapshot;
use super::{CubicBezier, FlowLayout, HoverTarget, TiltedEllipse, Vec2};
use crate::tokens::Palette;
use crate::ui::components::{c, weight};

/// Immutable frame inputs passed into [`paint_scene`].
pub(super) struct FlowSceneArgs<'a> {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) palette: Palette,
    pub(super) snapshot: &'a FlowSnapshot,
    pub(super) layout: &'a FlowLayout,
    pub(super) flights: &'a [FlowFlight],
    pub(super) ripples: &'a [HubRipple],
    pub(super) bezel_angle_deg: f32,
    pub(super) now_secs: f64,
    pub(super) hovered: Option<&'a HoverTarget>,
    pub(super) ui_font: SharedString,
    pub(super) mono_font: SharedString,
}

/// Paint the full multi-layered Swiss-instrument orbital canvas.
pub(super) fn paint_scene(scene: &FlowSceneArgs<'_>, window: &mut Window, cx: &mut App) {
    let origin = scene.bounds.origin;
    let w = f32::from(scene.bounds.size.width);
    let h = f32::from(scene.bounds.size.height);
    if w < 100.0 || h < 80.0 {
        return;
    }

    let p = scene.palette;
    let dark = p.is_dark();
    let ink = c(p.text_primary);
    let muted_ink = c(p.text_tertiary);
    let neon = NeonPalette::for_theme(p);
    let layout = scene.layout;
    let snapshot = scene.snapshot;

    // -------------------------------------------------- Layer 1: Architectural Dot Grid
    let grid_step = 18.0_f32;
    let dot_alpha = if dark { 0.10 } else { 0.11 };
    let dot_color = ink.alpha(dot_alpha);
    let mut gx = 10.0_f32;
    while gx < w - 8.0 {
        let mut gy = 10.0_f32;
        while gy < h - 8.0 {
            window.paint_quad(fill(
                Bounds::new(
                    point(origin.x + px(gx), origin.y + px(gy)),
                    gpui_kit::size(px(1.3), px(1.3)),
                ),
                dot_color,
            ));
            gy += grid_step;
        }
        gx += grid_step;
    }

    // -------------------------------------------------- Layer 2: Axes, Tilted Orbits & Accents
    let axis_col = ink.alpha(if dark { 0.06 } else { 0.055 });
    window.paint_quad(fill(
        Bounds::new(
            point(origin.x, origin.y + px(layout.hub_center.y)),
            gpui_kit::size(px(w), px(1.0)),
        ),
        axis_col,
    ));
    window.paint_quad(fill(
        Bounds::new(
            point(origin.x + px(layout.hub_center.x), origin.y + px(14.0)),
            gpui_kit::size(px(1.0), px(h - 20.0)),
        ),
        axis_col,
    ));

    let rx_base = (w * 0.19).clamp(110.0, 215.0);
    let ry_base = (h * 0.25).clamp(64.0, 88.0);
    let orbits = [
        (
            TiltedEllipse {
                center: layout.hub_center,
                rx: rx_base * 0.92,
                ry: ry_base * 0.96,
                tilt_rad: -0.14,
            },
            false,
            if dark { 0.14 } else { 0.12 },
        ),
        (
            TiltedEllipse {
                center: layout.hub_center,
                rx: rx_base * 1.48,
                ry: ry_base * 1.38,
                tilt_rad: -0.11,
            },
            true,
            if dark { 0.14 } else { 0.13 },
        ),
        (
            TiltedEllipse {
                center: Vec2::new(layout.hub_center.x - 10.0, layout.hub_center.y + 4.0),
                rx: rx_base * 1.98,
                ry: ry_base * 1.66,
                tilt_rad: -0.07,
            },
            false,
            if dark { 0.08 } else { 0.075 },
        ),
    ];

    let dash_orbit = [px(3.5), px(4.5)];
    for (orbit, dashed, alpha) in &orbits {
        if let Some(path) = orbit.build_arc_path(
            origin,
            (0.0, TAU),
            96,
            1.0,
            dashed.then_some(dash_orbit.as_slice()),
            true,
        ) {
            window.paint_path(path, ink.alpha(*alpha));
        }
    }

    if let Some(arc_path) =
        orbits[0]
            .0
            .build_arc_path(origin, (0.35, PI - 0.35), 40, 1.35, None, false)
    {
        window.paint_path(arc_path, ink.alpha(if dark { 0.28 } else { 0.24 }));
    }

    let micro_col = ink.alpha(if dark { 0.22 } else { 0.18 });
    for (orbit_idx, angle) in [(0, -0.45_f32), (1, 0.65), (1, 2.55), (2, -0.32), (2, 2.72)] {
        let pt = orbits[orbit_idx].0.point_at(angle);
        if pt.x > 16.0 && pt.x < w - 16.0 && pt.y > 16.0 && pt.y < h - 16.0 {
            paint_disc(window, origin, pt, 1.5, micro_col, 0.0, transparent_black());
        }
    }
    for cross_pt in [orbits[1].0.point_at(-0.22), orbits[1].0.point_at(PI - 0.42)] {
        if cross_pt.x > 30.0 && cross_pt.x < w - 24.0 && cross_pt.y > 24.0 && cross_pt.y < h - 24.0
        {
            let cross_c = ink.alpha(if dark { 0.20 } else { 0.16 });
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        origin.x + px(cross_pt.x - 4.0),
                        origin.y + px(cross_pt.y - 0.5),
                    ),
                    gpui_kit::size(px(8.0), px(1.0)),
                ),
                cross_c,
            ));
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        origin.x + px(cross_pt.x - 0.5),
                        origin.y + px(cross_pt.y - 4.0),
                    ),
                    gpui_kit::size(px(1.0), px(8.0)),
                ),
                cross_c,
            ));
        }
    }

    let is_standby = snapshot.is_standby();
    let compass_col = muted_ink.alpha(if dark { 0.42 } else { 0.36 });
    paint_canvas_label(
        window,
        cx,
        origin,
        Vec2::new(layout.hub_center.x, 10.0),
        "0°",
        CanvasLabelStyle {
            font_family: scene.mono_font.clone(),
            size_px: 9.0,
            weight: weight(400),
            color: compass_col,
            align: TextAlign::Center,
            tabular: true,
        },
    );
    if is_standby {
        let subtitle_y = (layout.hub_center.y + layout.bezel_radius + 24.0).min(h - 22.0);
        paint_canvas_label(
            window,
            cx,
            origin,
            Vec2::new(layout.hub_center.x, subtitle_y),
            "等待请求流入 · 产生真实调用后自动展示路径",
            CanvasLabelStyle {
                font_family: scene.ui_font.clone(),
                size_px: 12.0,
                weight: weight(400),
                color: muted_ink.alpha(if dark { 0.86 } else { 0.80 }),
                align: TextAlign::Center,
                tabular: false,
            },
        );
    } else {
        for (idx, roman) in ["I", "II", "III"].into_iter().enumerate() {
            let y_pos = layout.hub_center.y + layout.bezel_radius + 14.0 + (idx as f32) * 26.0;
            if y_pos < h - 10.0 {
                paint_canvas_label(
                    window,
                    cx,
                    origin,
                    Vec2::new(layout.hub_center.x, y_pos),
                    roman,
                    CanvasLabelStyle {
                        font_family: scene.mono_font.clone(),
                        size_px: 9.0,
                        weight: weight(400),
                        color: compass_col.alpha(compass_col.a * (1.0 - idx as f32 * 0.20)),
                        align: TextAlign::Center,
                        tabular: false,
                    },
                );
            }
        }
    }

    // -------------------------------------------------- Layer 3: Cubic Bezier Routes
    let hovered_agent = match scene.hovered {
        Some(HoverTarget::Agent(k)) => Some(k.as_str()),
        _ => None,
    };
    let hovered_provider = match scene.hovered {
        Some(HoverTarget::Provider(k)) => Some(k.as_str()),
        _ => None,
    };
    let hover_active = scene.hovered.is_some();

    let agent_pos_map: BTreeMap<&str, Vec2> = layout
        .agents
        .iter()
        .map(|n| (n.key.as_str(), n.center))
        .collect();
    let provider_pos_map: BTreeMap<&str, Vec2> = layout
        .providers
        .iter()
        .map(|n| (n.key.as_str(), n.center))
        .collect();

    let base_track_alpha = if dark { 0.065 } else { 0.05 };
    let base_idle_alpha = if dark { 0.16 } else { 0.13 };
    let dimmed_idle_alpha = base_idle_alpha * 0.45;
    let hover_route_col = if dark {
        neon.outbound_tube.alpha(0.68)
    } else {
        neon.outbound_tube.alpha(0.55)
    };

    for node in &layout.agents {
        let curve = CubicBezier::agent_to_hub(node.center, layout.ingress);
        let is_direct_hover = hovered_agent == Some(node.key.as_str())
            || matches!(scene.hovered, Some(HoverTarget::Hub))
            || hovered_provider.is_some_and(|pk| {
                snapshot
                    .recent_edges
                    .iter()
                    .any(|(ak, p)| ak == &node.key && p == pk)
            });
        paint_bezier_stroke(
            window,
            origin,
            curve,
            3.4,
            ink.alpha(if hover_active && !is_direct_hover {
                base_track_alpha * 0.45
            } else {
                base_track_alpha
            }),
            None,
        );
        if is_direct_hover {
            paint_bezier_stroke(
                window,
                origin,
                curve,
                5.5,
                neon.outbound_bloom.alpha(if dark { 0.14 } else { 0.10 }),
                None,
            );
            paint_bezier_stroke(window, origin, curve, 1.65, hover_route_col, None);
        } else {
            let alpha = if hover_active {
                dimmed_idle_alpha
            } else {
                base_idle_alpha
            };
            paint_bezier_stroke(window, origin, curve, 1.05, ink.alpha(alpha), None);
        }
    }

    for node in &layout.providers {
        let curve = CubicBezier::hub_to_provider(layout.egress, node.center);
        let is_direct_hover = hovered_provider == Some(node.key.as_str())
            || matches!(scene.hovered, Some(HoverTarget::Hub))
            || hovered_agent.is_some_and(|ak| {
                snapshot
                    .recent_edges
                    .iter()
                    .any(|(a, pk)| a == ak && pk == &node.key)
            });
        paint_bezier_stroke(
            window,
            origin,
            curve,
            3.4,
            ink.alpha(if hover_active && !is_direct_hover {
                base_track_alpha * 0.45
            } else {
                base_track_alpha
            }),
            None,
        );
        if is_direct_hover {
            paint_bezier_stroke(
                window,
                origin,
                curve,
                5.5,
                neon.return_bloom.alpha(if dark { 0.14 } else { 0.10 }),
                None,
            );
            paint_bezier_stroke(window, origin, curve, 1.65, hover_route_col, None);
        } else {
            let alpha = if hover_active {
                dimmed_idle_alpha
            } else {
                base_idle_alpha
            };
            paint_bezier_stroke(window, origin, curve, 1.05, ink.alpha(alpha), None);
        }
    }

    let dash_error = [px(5.0), px(4.5)];
    let now_secs = scene.now_secs;
    for flight in scene.flights {
        if let Some(&agent_pt) = agent_pos_map.get(flight.agent_key.as_str()) {
            let in_curve = CubicBezier::agent_to_hub(agent_pt, layout.ingress);
            if flight.is_error {
                let err_int = flight.ingress_intensity(now_secs);
                if err_int > 0.01 {
                    paint_bezier_stroke(
                        window,
                        origin,
                        in_curve,
                        6.5,
                        neon.error_bloom.alpha(0.16 * err_int),
                        None,
                    );
                    paint_bezier_stroke(
                        window,
                        origin,
                        in_curve,
                        1.7,
                        neon.error_tube.alpha(0.78 * err_int),
                        Some(&dash_error),
                    );
                }
                if let Some(t) = flight.error_pulse_t(now_secs) {
                    paint_neon_charging_beam(
                        window,
                        origin,
                        in_curve,
                        t,
                        FlowDirection::Forward,
                        neon.error(),
                    );
                } else if let Some(t) = flight.error_return_t(now_secs) {
                    paint_neon_charging_beam(
                        window,
                        origin,
                        in_curve,
                        t,
                        FlowDirection::Reverse,
                        neon.error(),
                    );
                }
            } else {
                let out_int = flight.outbound_ingress_intensity(now_secs);
                let ret_int = flight.return_ingress_intensity(now_secs);
                let p1_t = flight.phase1_t(now_secs);
                let p4_t = flight.phase4_return_t(now_secs);

                if out_int > 0.01 {
                    paint_neon_charged_rail(
                        window,
                        origin,
                        in_curve,
                        (0.0, p1_t.unwrap_or(1.0)),
                        out_int,
                        neon.outbound(),
                    );
                }
                if ret_int > 0.01 {
                    paint_neon_charged_rail(
                        window,
                        origin,
                        in_curve,
                        (p4_t.unwrap_or(0.0), 1.0),
                        ret_int,
                        neon.returning(),
                    );
                }
                if let Some(t) = p1_t {
                    paint_neon_charging_beam(
                        window,
                        origin,
                        in_curve,
                        t,
                        FlowDirection::Forward,
                        neon.outbound(),
                    );
                } else if let Some(t) = p4_t {
                    paint_neon_charging_beam(
                        window,
                        origin,
                        in_curve,
                        t,
                        FlowDirection::Reverse,
                        neon.returning(),
                    );
                }
            }
        }

        if !flight.is_error
            && let Some(&provider_pt) = provider_pos_map.get(flight.provider_key.as_str())
        {
            let out_curve = CubicBezier::hub_to_provider(layout.egress, provider_pt);
            let out_int = flight.outbound_egress_intensity(now_secs);
            let ret_int = flight.return_egress_intensity(now_secs);
            let p2_t = flight.phase2_t(now_secs);
            let p3_t = flight.phase3_return_t(now_secs);

            if out_int > 0.01 {
                paint_neon_charged_rail(
                    window,
                    origin,
                    out_curve,
                    (0.0, p2_t.unwrap_or(1.0)),
                    out_int,
                    neon.outbound(),
                );
            }
            if ret_int > 0.01 {
                paint_neon_charged_rail(
                    window,
                    origin,
                    out_curve,
                    (p3_t.unwrap_or(0.0), 1.0),
                    ret_int,
                    neon.returning(),
                );
            }
            if let Some(t) = p2_t {
                paint_neon_charging_beam(
                    window,
                    origin,
                    out_curve,
                    t,
                    FlowDirection::Forward,
                    neon.outbound(),
                );
            } else if let Some(t) = p3_t {
                paint_neon_charging_beam(
                    window,
                    origin,
                    out_curve,
                    t,
                    FlowDirection::Reverse,
                    neon.returning(),
                );
            }
        }
    }

    paint_hub_and_nodes(scene, window, cx);
}
