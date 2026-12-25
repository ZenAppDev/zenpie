use super::engine::{
    NodeVisualState, RippleKind, agent_state_from_flights, hub_charge_from_flights,
    provider_state_from_flights, socket_flashes_from_flights,
};
use super::paint::{
    CanvasAlign, CanvasLabelStyle, SignalPalette, paint_arc_stroke, paint_canvas_label,
    paint_circle_stroke, paint_clamped_label, paint_disc, paint_radial_glow, paint_rounded_pill,
    paint_zenpie_symbol,
};
use super::scene::{FlowSceneArgs, NodeIconVisual};
use super::{HoverTarget, Vec2};
use crate::ui::components::{c, weight};
use cpui::{Color, Painter};
use std::f32::consts::FRAC_PI_2;

struct NodePaintStyle {
    dark: bool,
    pill_fill: Color,
    rim: Color,
    ink: Color,
    muted: Color,
}

fn paint_node_shell(
    painter: &mut Painter<'_>,
    st: &NodePaintStyle,
    bounds: (f32, f32, f32, f32),
    (port, badge_y): (Vec2, f32),
    is_hov: bool,
    state: &NodeVisualState,
    accent: (Color, Color),
    icon: Option<&NodeIconVisual>,
) -> (f32, f32, f32) {
    let (accent_halo, accent_line) = accent;
    let opacity = if state.is_live || is_hov {
        1.0
    } else if state.opacity > 0.0 {
        state.opacity.clamp(0.0, 1.0)
    } else {
        0.90
    };
    let border_col = if state.is_live {
        accent_line.alpha(if st.dark { 0.85 } else { 0.78 })
    } else if is_hov {
        accent_line.alpha(0.65)
    } else if state.opacity > 0.05 {
        accent_line.alpha((if st.dark { 0.50 } else { 0.44 }) * state.opacity)
    } else {
        st.rim.alpha(st.rim.a * opacity)
    };
    paint_rounded_pill(
        painter,
        bounds,
        10.0,
        st.pill_fill.alpha(st.pill_fill.a * opacity),
        if state.is_live || is_hov { 1.35 } else { 1.0 },
        border_col,
        None,
    );
    let clear = Color::hex(0).alpha(0.0);
    let badge_s = 22.0;
    let bx0 = bounds.0 + 8.0;
    let by0 = badge_y - badge_s * 0.5;
    if let Some(parsed) = icon.and_then(|ic| ic.parsed.as_ref()) {
        let icon_s = 18.0;
        let ix = bx0 + (badge_s - icon_s) * 0.5;
        let iy = by0 + (badge_s - icon_s) * 0.5;
        parsed.paint_in_rect(painter, ix, iy, icon_s, icon_s, st.ink.alpha(opacity));
    } else {
        let badge_bounds = (bx0, by0, bx0 + badge_s, by0 + badge_s);
        let badge_fill = st
            .muted
            .alpha((if st.dark { 0.14 } else { 0.09 }) * opacity);
        let badge_border = if state.is_live || is_hov {
            accent_line.alpha((if st.dark { 0.40 } else { 0.30 }) * opacity)
        } else {
            st.rim.alpha(st.rim.a * opacity)
        };
        paint_rounded_pill(
            painter,
            badge_bounds,
            6.0,
            badge_fill,
            0.8,
            badge_border,
            None,
        );
        if let Some(ch) = icon.and_then(|ic| ic.monogram) {
            let mut buf = [0u8; 4];
            let glyph = ch.encode_utf8(&mut buf);
            let mono_fg = if state.is_live || is_hov {
                accent_line
            } else {
                st.muted
            };
            paint_canvas_label(
                painter,
                Vec2::new(bx0 + badge_s * 0.5, badge_y),
                glyph,
                CanvasLabelStyle {
                    mono: false,
                    size_px: 10.5,
                    weight: weight(600),
                    color: mono_fg.alpha(opacity),
                    align: CanvasAlign::Center,
                    tabular: false,
                },
            );
        } else {
            paint_disc(
                painter,
                Vec2::new(bx0 + badge_s * 0.5, badge_y),
                3.2,
                st.muted.alpha(0.65 * opacity),
                0.0,
                clear,
            );
        }
    }
    if state.is_live {
        let ind = Vec2::new(bx0 + badge_s - 1.0, by0 + badge_s - 1.0);
        paint_radial_glow(
            painter,
            ind,
            5.5 + 2.0 * state.thinking_intensity,
            accent_halo.alpha(if st.dark { 0.42 } else { 0.28 }),
        );
        paint_disc(painter, ind, 3.6, st.pill_fill.alpha(1.0), 0.0, clear);
        paint_disc(painter, ind, 2.5, accent_line, 0.0, clear);
    } else if state.opacity > 0.05 {
        let ind = Vec2::new(bx0 + badge_s - 1.0, by0 + badge_s - 1.0);
        paint_disc(painter, ind, 3.2, st.pill_fill.alpha(opacity), 0.0, clear);
        paint_disc(
            painter,
            ind,
            2.1,
            accent_line.alpha(0.75 * opacity),
            0.0,
            clear,
        );
    }
    paint_disc(
        painter,
        port,
        3.2,
        st.pill_fill.alpha(opacity),
        1.2,
        if state.is_live || state.opacity > 0.1 {
            accent_line.alpha(0.85 * opacity)
        } else {
            st.rim.alpha(opacity)
        },
    );
    (bounds.0 + 36.0, bounds.2, opacity)
}

pub fn paint_hub_and_nodes(scene: &FlowSceneArgs<'_>, painter: &mut Painter<'_>) {
    let p = scene.palette;
    let dark = p.is_dark();
    let ink = c(p.text_primary);
    let sub_ink = c(p.text_secondary);
    let muted_ink = c(p.text_tertiary());
    let (ok_col, err_col) = (c(p.ok), c(p.error));
    let clear = Color::hex(0).alpha(0.0);
    let signal = SignalPalette::for_theme(p);
    let (layout, snapshot, flights, now_secs) =
        (scene.layout, scene.snapshot, scene.flights, scene.now_secs);

    let medallion_fill = if dark {
        c(p.surface_container_high())
    } else {
        c(0xFFFFFF)
    };
    let medallion_rim = c(p.outline_variant()).alpha(if dark { 0.85 } else { 0.92 });
    let pill_fill = if dark {
        c(p.surface_container_high()).alpha(0.96)
    } else {
        c(0xFFFFFF).alpha(0.98)
    };
    let hub_hovered = matches!(scene.hovered, Some(HoverTarget::Hub));
    let (hub_out, hub_ret) = hub_charge_from_flights(flights, now_secs);
    let any_transit = flights.iter().any(|f| f.is_active());

    for ripple in scene.ripples {
        if let Some(prog) = ripple.progress(now_secs) {
            let r = layout.hub_radius + (layout.halo_radius * 0.92) * prog;
            let fade = (1.0 - prog) * (1.0 - prog);
            let (halo_c, ring_c) = match ripple.kind {
                RippleKind::Outbound => (signal.outbound_halo, signal.outbound_line),
                RippleKind::Return => (signal.return_halo, signal.return_line),
                RippleKind::Error => (signal.error_halo, signal.error_line),
            };
            paint_circle_stroke(
                painter,
                layout.hub_center,
                r,
                3.6,
                halo_c.alpha((if dark { 0.20 } else { 0.14 }) * fade),
                None,
            );
            paint_circle_stroke(
                painter,
                layout.hub_center,
                r,
                1.35,
                ring_c.alpha((if dark { 0.65 } else { 0.52 }) * fade),
                None,
            );
        }
    }

    let hub_glow = hub_out.max(hub_ret);
    let (hub_halo_c, hub_line_c) = if hub_ret >= hub_out {
        (signal.return_halo, signal.return_line)
    } else {
        (signal.outbound_halo, signal.outbound_line)
    };
    paint_radial_glow(
        painter,
        Vec2::new(layout.hub_center.x, layout.hub_center.y + 5.0),
        layout.hub_radius + 14.0,
        if dark {
            Color::hex(0x000000).alpha(0.32)
        } else {
            c(0x0F172A).alpha(0.09)
        },
    );
    if hub_glow > 0.04 {
        paint_radial_glow(
            painter,
            layout.hub_center,
            layout.hub_radius + 16.0 + 6.0 * hub_glow,
            hub_halo_c.alpha((if dark { 0.24 } else { 0.16 }) * hub_glow),
        );
    }
    if any_transit {
        let start = scene.halo_angle_deg.to_radians();
        paint_arc_stroke(
            painter,
            layout.hub_center,
            layout.hub_radius + 5.0,
            start,
            FRAC_PI_2 * 1.15,
            2.0,
            hub_line_c.alpha(if dark { 0.85 } else { 0.78 }),
        );
        paint_arc_stroke(
            painter,
            layout.hub_center,
            layout.hub_radius + 5.0,
            start + std::f32::consts::PI,
            FRAC_PI_2 * 0.75,
            1.4,
            hub_line_c.alpha(if dark { 0.42 } else { 0.36 }),
        );
    }
    let rim_col = if !snapshot.gateway_online {
        err_col.alpha(0.65)
    } else if hub_glow > 0.08 {
        hub_line_c.alpha(0.35 + 0.45 * hub_glow)
    } else if hub_hovered {
        signal.outbound_line.alpha(0.55)
    } else {
        medallion_rim
    };
    paint_disc(
        painter,
        layout.hub_center,
        layout.hub_radius,
        medallion_fill,
        if hub_glow > 0.1 || hub_hovered {
            1.4
        } else {
            1.1
        },
        rim_col,
    );
    paint_zenpie_symbol(
        painter,
        Vec2::new(
            layout.hub_center.x,
            layout.hub_center.y - layout.hub_radius * 0.16,
        ),
        (layout.hub_radius * 0.58).clamp(20.0, 26.0),
        dark,
    );
    paint_canvas_label(
        painter,
        Vec2::new(
            layout.hub_center.x,
            layout.hub_center.y + layout.hub_radius * 0.44,
        ),
        if !snapshot.gateway_online {
            "离线"
        } else {
            "ZENPIE"
        },
        CanvasLabelStyle {
            mono: true,
            size_px: 9.0,
            weight: weight(600),
            color: if !snapshot.gateway_online {
                err_col
            } else if hub_glow > 0.15 {
                hub_line_c
            } else {
                muted_ink.alpha(if dark { 0.88 } else { 0.84 })
            },
            align: CanvasAlign::Center,
            tabular: false,
        },
    );
    if snapshot.is_standby() {
        return;
    }

    let flashes = socket_flashes_from_flights(flights, now_secs);
    for (pt, out_f, ret_f) in [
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
    ] {
        let flash = out_f.max(ret_f);
        let (s_halo, s_line) = if ret_f > out_f {
            (signal.return_halo, signal.return_line)
        } else {
            (signal.outbound_halo, signal.outbound_line)
        };
        if flash > 0.08 {
            paint_radial_glow(
                painter,
                pt,
                8.0 + 3.0 * flash,
                s_halo.alpha((if dark { 0.30 } else { 0.20 }) * flash),
            );
        }
        paint_disc(
            painter,
            pt,
            4.2,
            medallion_fill,
            if flash > 0.15 { 1.3 } else { 1.0 },
            if flash > 0.15 {
                s_line.alpha(0.75 * flash)
            } else {
                medallion_rim
            },
        );
        paint_disc(
            painter,
            pt,
            1.9,
            if flash > 0.18 {
                s_line
            } else {
                muted_ink.alpha(0.72)
            },
            0.0,
            clear,
        );
    }

    let node_st = NodePaintStyle {
        dark,
        pill_fill,
        rim: medallion_rim,
        ink,
        muted: muted_ink,
    };
    let hovered_agent = match scene.hovered {
        Some(HoverTarget::Agent(k)) => Some(k.as_str()),
        _ => None,
    };
    let hovered_provider = match scene.hovered {
        Some(HoverTarget::Provider(k)) => Some(k.as_str()),
        _ => None,
    };

    for (idx, pos) in layout.agents.iter().enumerate() {
        let Some(agent) = snapshot.agents.get(idx) else {
            continue;
        };
        let is_hov = hovered_agent == Some(pos.key.as_str());
        let state = agent_state_from_flights(flights, &pos.key, now_secs);
        let cy = (pos.pill_bounds.1 + pos.pill_bounds.3) * 0.5;
        let (tx, r, opacity) = paint_node_shell(
            painter,
            &node_st,
            pos.pill_bounds,
            (pos.port, cy),
            is_hov,
            &state,
            resolve_node_accent(&state, &signal),
            scene.agent_icons.get(idx),
        );
        paint_clamped_label(
            painter,
            Vec2::new(tx, cy),
            &agent.label,
            (r - tx - 12.0).max(24.0),
            CanvasLabelStyle {
                mono: false,
                size_px: 12.5,
                weight: weight(if state.is_live || is_hov { 600 } else { 500 }),
                color: ink.alpha(opacity),
                align: CanvasAlign::Left,
                tabular: false,
            },
        );
    }

    for (idx, pos) in layout.providers.iter().enumerate() {
        let Some(prov) = snapshot.providers.get(idx) else {
            continue;
        };
        let is_hov = hovered_provider == Some(pos.key.as_str());
        let state = provider_state_from_flights(flights, &pos.key, now_secs);
        let accent = resolve_node_accent(&state, &signal);
        let (_, t, _, b) = pos.pill_bounds;
        let cy = (t + b) * 0.5;
        let has_model = prov.latest_model.is_some() && (b - t) >= 40.0;
        let title_y = if has_model { cy - 6.5 } else { cy };
        let (tx, r, opacity) = paint_node_shell(
            painter,
            &node_st,
            pos.pill_bounds,
            (pos.port, cy),
            is_hov,
            &state,
            accent,
            scene.provider_icons.get(idx),
        );

        let right_reserve = if let Some(badge) = state.phase_badge.as_deref() {
            paint_canvas_label(
                painter,
                Vec2::new(r - 10.0, title_y),
                badge,
                CanvasLabelStyle {
                    mono: true,
                    size_px: 9.5,
                    weight: weight(600),
                    color: accent.1.alpha(0.95 * opacity),
                    align: CanvasAlign::Right,
                    tabular: true,
                },
            ) + 16.0
        } else if prov.total_keys > 0 {
            let ratio_col = if prov.healthy_keys == 0 {
                err_col
            } else if prov.healthy_keys < prov.total_keys {
                c(p.warn)
            } else if state.is_live || is_hov {
                ok_col
            } else {
                muted_ink
            };
            paint_canvas_label(
                painter,
                Vec2::new(r - 10.0, title_y),
                &format!("{}/{}", prov.healthy_keys, prov.total_keys),
                CanvasLabelStyle {
                    mono: true,
                    size_px: 10.0,
                    weight: weight(500),
                    color: ratio_col.alpha(0.88 * opacity),
                    align: CanvasAlign::Right,
                    tabular: true,
                },
            ) + 16.0
        } else {
            10.0
        };

        paint_clamped_label(
            painter,
            Vec2::new(tx, title_y),
            &prov.label,
            (r - tx - right_reserve).max(24.0),
            CanvasLabelStyle {
                mono: false,
                size_px: 12.5,
                weight: weight(if state.is_live || is_hov { 600 } else { 500 }),
                color: ink.alpha(opacity),
                align: CanvasAlign::Left,
                tabular: false,
            },
        );
        if has_model && let Some(model_name) = prov.latest_model.as_deref() {
            paint_clamped_label(
                painter,
                Vec2::new(tx, cy + 7.5),
                model_name,
                (r - tx - 10.0).max(24.0),
                CanvasLabelStyle {
                    mono: true,
                    size_px: 10.0,
                    weight: weight(400),
                    color: if state.is_live {
                        accent.1.alpha(0.92)
                    } else {
                        sub_ink.alpha(0.84 * opacity)
                    },
                    align: CanvasAlign::Left,
                    tabular: false,
                },
            );
        }
    }
}

pub fn resolve_node_accent(state: &NodeVisualState, signal: &SignalPalette) -> (Color, Color) {
    if state.error_intensity > 0.08 {
        (signal.error_halo, signal.error_line)
    } else if state.thinking_intensity > 0.08 {
        (signal.thinking_halo, signal.thinking_line)
    } else if state.tool_intensity > 0.08 {
        (signal.tool_halo, signal.tool_line)
    } else if state.return_intensity >= state.active_intensity * 0.65
        && state.return_intensity > 0.08
    {
        (signal.return_halo, signal.return_line)
    } else {
        (signal.outbound_halo, signal.outbound_line)
    }
}
