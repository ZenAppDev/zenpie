//! Orbital canvas scene painting (Layers 4–5): Center ZenPie Hub medallion, rotating compass bezel,
//! directional sockets, left-arc Agent nodes, and right-arc Provider nodes.

use std::f32::consts::TAU;

use gpui_kit::*;

use super::engine::{
    RippleKind, agent_state_from_flights, hub_charge_from_flights, provider_state_from_flights,
    socket_flashes_from_flights,
};
use super::paint::{
    CanvasLabelStyle, NeonPalette, paint_canvas_label, paint_circle_stroke, paint_disc,
    paint_zenpie_symbol,
};
use super::scene::FlowSceneArgs;
use super::{HoverTarget, Vec2};
use crate::ui::components::{c, weight};

pub(super) fn paint_hub_and_nodes(scene: &FlowSceneArgs<'_>, window: &mut Window, cx: &mut App) {
    let origin = scene.bounds.origin;
    let p = scene.palette;
    let dark = p.is_dark();
    let ink = c(p.text_primary);
    let sub_ink = c(p.text_secondary);
    let muted_ink = c(p.text_tertiary);
    let accent = c(p.accent);
    let ok_col = c(p.ok);
    let err_col = c(p.error);
    let neon = NeonPalette::for_theme(p);
    let layout = scene.layout;
    let snapshot = scene.snapshot;
    let flights = scene.flights;
    let now_secs = scene.now_secs;

    let medallion_fill = if dark { c(0x1C222E) } else { c(0xFFFFFF) };
    let medallion_rim = if dark {
        c(0xFFFFFF).alpha(0.14)
    } else {
        c(0x1F2430).alpha(0.12)
    };

    // -------------------------------------------------- Layer 4: Center Hub Medallion
    let hub_hovered = matches!(scene.hovered, Some(HoverTarget::Hub));
    let (hub_out_charge, hub_ret_charge) = hub_charge_from_flights(flights, now_secs);

    for ripple in scene.ripples {
        if let Some(prog) = ripple.progress(now_secs) {
            let r = layout.hub_radius + (layout.bezel_radius * 0.90) * prog;
            let fade = (1.0 - prog) * (1.0 - prog);
            let (bloom_c, ring_c) = match ripple.kind {
                RippleKind::Outbound => (neon.outbound_bloom, neon.outbound_tube),
                RippleKind::Return => (neon.return_bloom, neon.return_tube),
                RippleKind::Error => (neon.error_bloom, neon.error_tube),
            };
            paint_circle_stroke(
                window,
                origin,
                layout.hub_center,
                r,
                4.5,
                bloom_c.alpha((if dark { 0.24 } else { 0.16 }) * fade),
                None,
            );
            paint_circle_stroke(
                window,
                origin,
                layout.hub_center,
                r,
                1.55,
                ring_c.alpha((if dark { 0.72 } else { 0.56 }) * fade),
                None,
            );
        }
    }

    let bezel_alpha = if hub_hovered {
        if dark { 0.30 } else { 0.24 }
    } else if dark {
        0.16
    } else {
        0.14
    };
    paint_circle_stroke(
        window,
        origin,
        layout.hub_center,
        layout.bezel_radius,
        1.0,
        ink.alpha(bezel_alpha),
        None,
    );
    paint_circle_stroke(
        window,
        origin,
        layout.hub_center,
        layout.bezel_radius - 7.5,
        0.9,
        ink.alpha(bezel_alpha * 0.65),
        Some(&[px(2.0), px(3.5)]),
    );

    let rot_rad = scene.bezel_angle_deg.to_radians();
    for i in 0..48 {
        let angle = rot_rad + (i as f32 / 48.0) * TAU;
        let is_cardinal = i % 12 == 0;
        let is_major = i % 4 == 0;
        let inner_r = if is_cardinal {
            layout.bezel_radius - 10.0
        } else if is_major {
            layout.bezel_radius - 6.0
        } else {
            layout.bezel_radius - 3.2
        };
        let outer_r = layout.bezel_radius - 0.8;
        let tick_w = if is_cardinal { 1.35 } else { 0.9 };
        let tick_alpha = if is_cardinal {
            bezel_alpha * 1.9
        } else if is_major {
            bezel_alpha * 1.25
        } else {
            bezel_alpha * 0.72
        };
        let p0 = Vec2::new(
            layout.hub_center.x + inner_r * angle.cos(),
            layout.hub_center.y + inner_r * angle.sin(),
        );
        let p1 = Vec2::new(
            layout.hub_center.x + outer_r * angle.cos(),
            layout.hub_center.y + outer_r * angle.sin(),
        );
        let mut pb = PathBuilder::stroke(px(tick_w));
        pb.move_to(p0.to_gpui(origin));
        pb.line_to(p1.to_gpui(origin));
        if let Ok(path) = pb.build() {
            window.paint_path(path, ink.alpha(tick_alpha));
        }
    }

    let med_d = layout.hub_radius * 2.0;
    let med_bounds = Bounds::new(
        point(
            origin.x + px(layout.hub_center.x - layout.hub_radius),
            origin.y + px(layout.hub_center.y - layout.hub_radius),
        ),
        gpui_kit::size(px(med_d), px(med_d)),
    );
    let hub_glow_strength = hub_out_charge.max(hub_ret_charge);
    let (hub_glow_bloom, hub_glow_tube) = if hub_ret_charge >= hub_out_charge {
        (neon.return_bloom, neon.return_tube)
    } else {
        (neon.outbound_bloom, neon.outbound_tube)
    };
    let med_shadows = if dark {
        [
            BoxShadow {
                color: Hsla::black().alpha(0.42),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(22.0),
                spread_radius: px(1.0),
                inset: false,
            },
            BoxShadow {
                color: if hub_glow_strength > 0.05 {
                    hub_glow_bloom.alpha(0.14 + 0.28 * hub_glow_strength)
                } else {
                    accent.alpha(if hub_hovered { 0.22 } else { 0.08 })
                },
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(16.0 + 10.0 * hub_glow_strength),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    } else {
        [
            BoxShadow {
                color: c(0x0F172A).alpha(0.11),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(20.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: if hub_glow_strength > 0.05 {
                    hub_glow_bloom.alpha(0.12 + 0.20 * hub_glow_strength)
                } else {
                    c(0x0F172A).alpha(0.05)
                },
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(8.0 + 12.0 * hub_glow_strength),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    };
    window.paint_drop_shadows(
        med_bounds,
        Corners::all(px(layout.hub_radius)),
        &med_shadows,
    );

    if hub_glow_strength > 0.04 {
        paint_circle_stroke(
            window,
            origin,
            layout.hub_center,
            layout.hub_radius + 2.4,
            5.0,
            hub_glow_bloom.alpha((if dark { 0.26 } else { 0.18 }) * hub_glow_strength),
            None,
        );
        paint_circle_stroke(
            window,
            origin,
            layout.hub_center,
            layout.hub_radius + 1.4,
            1.6,
            hub_glow_tube.alpha((if dark { 0.85 } else { 0.72 }) * hub_glow_strength),
            None,
        );
    }

    paint_disc(
        window,
        origin,
        layout.hub_center,
        layout.hub_radius,
        medallion_fill,
        1.1,
        if hub_glow_strength > 0.08 {
            hub_glow_tube.alpha(0.45 * hub_glow_strength)
        } else {
            medallion_rim
        },
    );
    paint_circle_stroke(
        window,
        origin,
        layout.hub_center,
        layout.hub_radius - 3.5,
        0.85,
        ink.alpha(if dark { 0.09 } else { 0.06 }),
        None,
    );

    let symbol_h = (layout.hub_radius * 0.64).clamp(23.0, 30.0);
    paint_zenpie_symbol(
        window,
        origin,
        Vec2::new(
            layout.hub_center.x,
            layout.hub_center.y - layout.hub_radius * 0.16,
        ),
        symbol_h,
        dark,
    );

    let hub_caption = if !snapshot.gateway_online {
        "离线"
    } else {
        "ZENPIE"
    };
    paint_canvas_label(
        window,
        cx,
        origin,
        Vec2::new(
            layout.hub_center.x,
            layout.hub_center.y + layout.hub_radius * 0.45,
        ),
        hub_caption,
        CanvasLabelStyle {
            font_family: scene.mono_font.clone(),
            size_px: 9.5,
            weight: weight(600),
            color: if !snapshot.gateway_online {
                err_col
            } else if hub_glow_strength > 0.12 {
                hub_glow_tube
            } else {
                muted_ink.alpha(if dark { 0.86 } else { 0.82 })
            },
            align: TextAlign::Center,
            tabular: false,
        },
    );

    if !snapshot.is_standby() {
        let flashes = socket_flashes_from_flights(flights, now_secs);
        let sockets = [
            (
                layout.ingress,
                flashes.ingress_outbound,
                flashes.ingress_return,
            ),
            (
                layout.egress,
                flashes.egress_outbound,
                flashes.egress_return,
            ),
        ];

        for (socket_pt, out_f, ret_f) in sockets {
            let flash = out_f.max(ret_f);
            let (s_bloom, s_tube) = if ret_f > out_f {
                (neon.return_bloom, neon.return_tube)
            } else {
                (neon.outbound_bloom, neon.outbound_tube)
            };
            if flash > 0.05 {
                paint_disc(
                    window,
                    origin,
                    socket_pt,
                    8.5 + 4.0 * flash,
                    s_bloom.alpha((if dark { 0.34 } else { 0.24 }) * flash),
                    0.0,
                    transparent_black(),
                );
            }
            paint_disc(
                window,
                origin,
                socket_pt,
                5.2,
                medallion_fill,
                if flash > 0.15 { 1.4 } else { 1.0 },
                if flash > 0.15 {
                    s_tube.alpha(0.75 * flash)
                } else {
                    ink.alpha(if dark { 0.26 } else { 0.18 })
                },
            );
            paint_disc(
                window,
                origin,
                socket_pt,
                2.4,
                if flash > 0.20 {
                    s_tube
                } else {
                    ink.alpha(0.78)
                },
                0.0,
                transparent_black(),
            );
        }
    }

    // -------------------------------------------------- Layer 5: Left Agent & Right Provider Nodes
    let hovered_agent = match scene.hovered {
        Some(HoverTarget::Agent(k)) => Some(k.as_str()),
        _ => None,
    };
    let hovered_provider = match scene.hovered {
        Some(HoverTarget::Provider(k)) => Some(k.as_str()),
        _ => None,
    };
    let node_surface = if dark { c(0x161B26) } else { c(0xFFFFFF) };

    for (idx, pos) in layout.agents.iter().enumerate() {
        let Some(agent) = snapshot.agents.get(idx) else {
            continue;
        };
        let is_hov = hovered_agent == Some(pos.key.as_str());
        let state = agent_state_from_flights(flights, &pos.key, now_secs);
        let active_int = state.active_intensity;
        let ret_int = state.return_intensity;
        let error_int = state.error_intensity;
        let is_ret_dom = ret_int >= active_int * 0.65 && ret_int > 0.12;
        let (node_bloom, node_tube) = if is_ret_dom {
            (neon.return_bloom, neon.return_tube)
        } else {
            (neon.outbound_bloom, neon.outbound_tube)
        };

        if let Some(prog) = state.pulse_progress {
            let pr = 8.5 + 15.0 * prog;
            let pcol = if error_int > active_int {
                neon.error_tube
            } else {
                neon.outbound_tube
            };
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                pr,
                1.4,
                pcol.alpha(0.55 * (1.0 - prog)),
                None,
            );
        }

        if let Some(rprog) = state.return_pulse_progress {
            let pr = 9.0 + 18.0 * rprog;
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                pr,
                3.2,
                neon.return_bloom.alpha(0.24 * (1.0 - rprog)),
                None,
            );
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                pr,
                1.5,
                neon.return_tube.alpha(0.75 * (1.0 - rprog)),
                None,
            );
        }

        if active_int > 0.12 {
            paint_disc(
                window,
                origin,
                pos.center,
                10.5,
                node_bloom.alpha((if dark { 0.26 } else { 0.18 }) * active_int),
                0.0,
                transparent_black(),
            );
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                8.4,
                1.35,
                node_tube.alpha(0.40 + 0.50 * active_int),
                None,
            );
            paint_disc(
                window,
                origin,
                pos.center,
                4.4,
                node_tube,
                0.0,
                transparent_black(),
            );
        } else if error_int > 0.12 {
            paint_disc(
                window,
                origin,
                pos.center,
                8.5,
                neon.error_bloom.alpha(0.20 * error_int),
                0.0,
                transparent_black(),
            );
            paint_disc(
                window,
                origin,
                pos.center,
                4.0,
                node_surface,
                1.7,
                neon.error_tube,
            );
        } else if is_hov {
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                8.0,
                1.0,
                neon.outbound_tube.alpha(0.50),
                None,
            );
            paint_disc(window, origin, pos.center, 4.2, node_surface, 1.7, ink);
        } else {
            let stroke_a = if agent.detected { 0.34 } else { 0.20 };
            paint_disc(
                window,
                origin,
                pos.center,
                3.6,
                node_surface,
                1.25,
                ink.alpha(stroke_a),
            );
        }

        let label_col = if active_int > 0.2 || is_hov {
            ink
        } else if error_int > 0.2 {
            ink.alpha(0.86)
        } else if agent.detected {
            sub_ink
        } else {
            muted_ink.alpha(0.75)
        };
        let label_weight = if active_int > 0.2 || is_hov {
            weight(600)
        } else {
            weight(400)
        };
        paint_canvas_label(
            window,
            cx,
            origin,
            Vec2::new(pos.center.x - 14.0, pos.center.y),
            agent.label.clone(),
            CanvasLabelStyle {
                font_family: scene.ui_font.clone(),
                size_px: 12.5,
                weight: label_weight,
                color: label_col,
                align: TextAlign::Right,
                tabular: false,
            },
        );
    }

    let show_model_sub = layout.providers.len() <= 4;
    for (idx, pos) in layout.providers.iter().enumerate() {
        let Some(prov) = snapshot.providers.get(idx) else {
            continue;
        };
        let is_hov = hovered_provider == Some(pos.key.as_str());
        let state = provider_state_from_flights(flights, &pos.key, now_secs);
        let active_int = state.active_intensity;
        let ret_int = state.return_intensity;
        let is_ret_dom = ret_int >= active_int * 0.60 && ret_int > 0.12;
        let (node_bloom, node_tube) = if is_ret_dom {
            (neon.return_bloom, neon.return_tube)
        } else {
            (neon.outbound_bloom, neon.outbound_tube)
        };

        if let Some(prog) = state.pulse_progress {
            let pr = 9.0 + 16.0 * prog;
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                pr,
                3.0,
                node_bloom.alpha(0.22 * (1.0 - prog)),
                None,
            );
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                pr,
                1.4,
                node_tube.alpha(0.68 * (1.0 - prog)),
                None,
            );
        }

        if active_int > 0.12 {
            paint_disc(
                window,
                origin,
                pos.center,
                10.5,
                node_bloom.alpha((if dark { 0.26 } else { 0.18 }) * active_int),
                0.0,
                transparent_black(),
            );
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                8.4,
                1.35,
                node_tube.alpha(0.40 + 0.50 * active_int),
                None,
            );
            paint_disc(
                window,
                origin,
                pos.center,
                4.4,
                node_tube,
                0.0,
                transparent_black(),
            );
        } else if is_hov {
            paint_circle_stroke(
                window,
                origin,
                pos.center,
                8.0,
                1.0,
                neon.return_tube.alpha(0.50),
                None,
            );
            paint_disc(window, origin, pos.center, 4.2, node_surface, 1.7, ink);
        } else {
            let stroke_a = if prov.total_keys > 0 { 0.34 } else { 0.20 };
            paint_disc(
                window,
                origin,
                pos.center,
                3.6,
                node_surface,
                1.25,
                ink.alpha(stroke_a),
            );
        }

        let label_col = if active_int > 0.2 || is_hov {
            ink
        } else if prov.total_keys > 0 || prov.recent_requests > 0 {
            sub_ink
        } else {
            muted_ink.alpha(0.75)
        };
        let label_weight = if active_int > 0.2 || is_hov {
            weight(600)
        } else {
            weight(400)
        };

        let has_model_sub = show_model_sub && prov.latest_model.is_some();
        let title_y = if has_model_sub {
            pos.center.y - 5.5
        } else {
            pos.center.y
        };
        let label_anchor = Vec2::new(pos.center.x + 14.0, title_y);
        let label_w = paint_canvas_label(
            window,
            cx,
            origin,
            label_anchor,
            prov.label.clone(),
            CanvasLabelStyle {
                font_family: scene.ui_font.clone(),
                size_px: 12.5,
                weight: label_weight,
                color: label_col,
                align: TextAlign::Left,
                tabular: false,
            },
        );

        if prov.total_keys > 0 {
            let ratio_str = format!("{}/{}", prov.healthy_keys, prov.total_keys);
            let ratio_col = if prov.healthy_keys == 0 {
                err_col.alpha(0.85)
            } else if prov.healthy_keys < prov.total_keys {
                c(p.warn).alpha(0.88)
            } else if active_int > 0.2 || is_hov {
                ok_col.alpha(0.90)
            } else {
                muted_ink.alpha(0.78)
            };
            paint_canvas_label(
                window,
                cx,
                origin,
                Vec2::new(pos.center.x + 14.0 + f32::from(label_w) + 9.0, title_y),
                ratio_str,
                CanvasLabelStyle {
                    font_family: scene.mono_font.clone(),
                    size_px: 11.0,
                    weight: weight(400),
                    color: ratio_col,
                    align: TextAlign::Left,
                    tabular: true,
                },
            );
        }

        if has_model_sub && let Some(model_name) = prov.latest_model.as_deref() {
            let model_col = if active_int > 0.25 {
                node_tube.alpha(0.92)
            } else if is_hov {
                sub_ink
            } else {
                muted_ink.alpha(0.78)
            };
            paint_canvas_label(
                window,
                cx,
                origin,
                Vec2::new(pos.center.x + 14.0, pos.center.y + 8.5),
                model_name.to_string(),
                CanvasLabelStyle {
                    font_family: scene.mono_font.clone(),
                    size_px: 10.0,
                    weight: weight(400),
                    color: model_col,
                    align: TextAlign::Left,
                    tabular: false,
                },
            );
        }
    }
}
