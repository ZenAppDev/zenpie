//! Minimalist ZenPie Hub medallion, crisp pill-style Agent & Provider nodes with clear
//! active-vs-10s-retained visual distinction, and calm standby ghost lanes via CPUI [`Painter`].

use std::f32::consts::FRAC_PI_2;

use cpui::{Color, Painter};

use super::engine::{
    RippleKind, agent_state_from_flights, hub_charge_from_flights, provider_state_from_flights,
    socket_flashes_from_flights,
};
use super::paint::{
    CanvasAlign, CanvasLabelStyle, SignalPalette, paint_arc_stroke, paint_canvas_label,
    paint_circle_stroke, paint_clamped_label, paint_disc, paint_radial_glow, paint_retention_bar,
    paint_rounded_pill, paint_zenpie_symbol,
};
use super::scene::FlowSceneArgs;
use super::{HoverTarget, Vec2};
use crate::ui::components::{c, weight};

pub(super) fn paint_hub_and_nodes(scene: &FlowSceneArgs<'_>, painter: &mut Painter<'_>) {
    let p = scene.palette;
    let dark = p.is_dark();
    let ink = c(p.text_primary);
    let sub_ink = c(p.text_secondary);
    let muted_ink = c(p.text_tertiary());
    let ok_col = c(p.ok);
    let err_col = c(p.error);
    let clear = Color::hex(0).alpha(0.0);
    let signal = SignalPalette::for_theme(p);
    let layout = scene.layout;
    let snapshot = scene.snapshot;
    let flights = scene.flights;
    let now_secs = scene.now_secs;

    let medallion_fill = if dark {
        c(p.surface_container_high())
    } else {
        c(0xFFFFFF)
    };
    let medallion_rim = c(p.outline_variant()).alpha(if dark { 0.85 } else { 0.92 });
    let pill_fill = if dark {
        c(p.surface_container_high()).alpha(if p.is_translucent() { 0.86 } else { 0.96 })
    } else {
        c(0xFFFFFF).alpha(if p.is_translucent() { 0.88 } else { 0.98 })
    };

    // -------------------------------------------------- Centered ZenPie Hub Medallion
    let hub_hovered = matches!(scene.hovered, Some(HoverTarget::Hub));
    let (hub_out_charge, hub_ret_charge) = hub_charge_from_flights(flights, now_secs);
    let any_transit = flights.iter().any(|f| f.is_in_transit(now_secs));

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

    let hub_glow = hub_out_charge.max(hub_ret_charge);
    let (hub_halo_c, hub_line_c) = if hub_ret_charge >= hub_out_charge {
        (signal.return_halo, signal.return_line)
    } else {
        (signal.outbound_halo, signal.outbound_line)
    };

    // Soft elevation shadow under the medallion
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

    // Minimalist rotating orbital arc ONLY during active moving transit (replaces 48 jagged bezel ticks)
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

    let symbol_h = (layout.hub_radius * 0.58).clamp(20.0, 26.0);
    paint_zenpie_symbol(
        painter,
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
        painter,
        Vec2::new(
            layout.hub_center.x,
            layout.hub_center.y + layout.hub_radius * 0.44,
        ),
        hub_caption,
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

    // Subtle ingress / egress port sockets on the Hub perimeter
    let flashes = socket_flashes_from_flights(flights, now_secs);
    for (socket_pt, out_f, ret_f) in [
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
                socket_pt,
                8.0 + 3.0 * flash,
                s_halo.alpha((if dark { 0.30 } else { 0.20 }) * flash),
            );
        }
        paint_disc(
            painter,
            socket_pt,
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
            socket_pt,
            1.9,
            if flash > 0.18 {
                s_line
            } else {
                muted_ink.alpha(if snapshot.is_standby() { 0.45 } else { 0.72 })
            },
            0.0,
            clear,
        );
    }

    // -------------------------------------------------- Standby Ghost Lanes
    if snapshot.is_standby() {
        let ghost_fill = if dark {
            c(p.surface_container_high()).alpha(0.42)
        } else {
            c(0xFFFFFF).alpha(0.65)
        };
        let ghost_border = c(p.outline_variant()).alpha(if dark { 0.55 } else { 0.75 });
        let ghost_dash = [4.0_f32, 3.5];

        let agent_sub = if snapshot.telemetry.detected_agents > 0 {
            format!("已检测到 {} 款", snapshot.telemetry.detected_agents)
        } else {
            "等待接入工具".into()
        };
        paint_standby_pill(
            painter,
            layout.standby_agent_pill,
            Vec2::new(layout.standby_agent_pill.2, layout.hub_center.y),
            "本地 AI 工具",
            &agent_sub,
            ghost_fill,
            ghost_border,
            &ghost_dash,
            sub_ink,
            muted_ink,
        );

        let prov_sub = if snapshot.telemetry.total_keys > 0 {
            format!(
                "{}/{} 可用密钥",
                snapshot.telemetry.healthy_keys, snapshot.telemetry.total_keys
            )
        } else if snapshot.telemetry.configured_providers > 0 {
            format!("{} 个模型源已就绪", snapshot.telemetry.configured_providers)
        } else {
            "等待配置密钥".into()
        };
        paint_standby_pill(
            painter,
            layout.standby_provider_pill,
            Vec2::new(layout.standby_provider_pill.0, layout.hub_center.y),
            "模型与工具服务",
            &prov_sub,
            ghost_fill,
            ghost_border,
            &ghost_dash,
            sub_ink,
            muted_ink,
        );
        return;
    }

    // -------------------------------------------------- Active / 10s-Retained Agent Pills (Left)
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
        let active_int = state.active_intensity;
        let ret_int = state.return_intensity;
        let error_int = state.error_intensity;
        let is_ret_dom = ret_int >= active_int * 0.65 && ret_int > 0.08;
        let (accent_halo, accent_line) = if error_int > active_int && error_int > 0.08 {
            (signal.error_halo, signal.error_line)
        } else if is_ret_dom {
            (signal.return_halo, signal.return_line)
        } else {
            (signal.outbound_halo, signal.outbound_line)
        };

        // Smooth fade factor during the final 3s of the 10-second retention window
        let card_opacity = if state.is_in_transit || is_hov {
            1.0
        } else if state.retention_remaining_secs.is_some() {
            (0.32 + 0.68 * state.retained_opacity).clamp(0.0, 1.0)
        } else {
            0.92
        };

        let border_col = if state.is_in_transit {
            accent_line.alpha(if dark { 0.85 } else { 0.78 })
        } else if is_hov {
            accent_line.alpha(0.65)
        } else if state.retained_opacity > 0.05 {
            accent_line.alpha((if dark { 0.45 } else { 0.40 }) * state.retained_opacity)
        } else {
            medallion_rim.alpha(medallion_rim.a * card_opacity)
        };

        paint_rounded_pill(
            painter,
            pos.pill_bounds,
            10.0,
            pill_fill.alpha(pill_fill.a * card_opacity),
            if state.is_in_transit || is_hov {
                1.35
            } else {
                1.0
            },
            border_col,
            None,
        );

        let (l, t, r, b) = pos.pill_bounds;
        let cy = (t + b) * 0.5;
        let dot_pt = Vec2::new(l + 13.0, cy);
        if state.is_in_transit {
            paint_radial_glow(
                painter,
                dot_pt,
                7.5,
                accent_halo.alpha(if dark { 0.38 } else { 0.25 }),
            );
            paint_disc(painter, dot_pt, 3.6, accent_line, 0.0, clear);
        } else if state.retention_remaining_secs.is_some() {
            // Distinct calm ring-dot for 10s-retained nodes (vs solid glowing dot for live transit)
            paint_disc(
                painter,
                dot_pt,
                3.4,
                accent_line.alpha(0.24 * card_opacity),
                1.3,
                accent_line.alpha(0.85 * card_opacity),
            );
        } else {
            paint_disc(
                painter,
                dot_pt,
                3.0,
                muted_ink.alpha(0.55 * card_opacity),
                0.0,
                clear,
            );
        }

        // Optional right-side countdown badge during 10s retention
        let mut right_reserve = 12.0;
        if !state.is_in_transit
            && let Some(rem) = state.retention_remaining_secs
        {
            let secs = rem.ceil().max(1.0) as u32;
            let tag = format!("{secs}s");
            let tag_w = paint_canvas_label(
                painter,
                Vec2::new(r - 11.0, cy),
                &tag,
                CanvasLabelStyle {
                    mono: true,
                    size_px: 10.0,
                    weight: weight(500),
                    color: muted_ink.alpha(0.82 * card_opacity),
                    align: CanvasAlign::Right,
                    tabular: true,
                },
            );
            right_reserve = tag_w + 18.0;
        }

        let text_x = l + 24.0;
        let avail_w = (r - text_x - right_reserve).max(24.0);
        paint_clamped_label(
            painter,
            Vec2::new(text_x, cy),
            &agent.label,
            avail_w,
            CanvasLabelStyle {
                mono: false,
                size_px: 12.5,
                weight: if state.is_in_transit || is_hov {
                    weight(600)
                } else {
                    weight(500)
                },
                color: ink.alpha(card_opacity),
                align: CanvasAlign::Left,
                tabular: false,
            },
        );

        // Subtle 10s retention hairline bar along the bottom edge of retained pills
        if !state.is_in_transit
            && let Some(frac) = state.retention_fraction
        {
            paint_retention_bar(
                painter,
                pos.pill_bounds,
                frac,
                ink.alpha((if dark { 0.08 } else { 0.06 }) * card_opacity),
                accent_line.alpha((if dark { 0.72 } else { 0.68 }) * card_opacity),
            );
        }

        // Right anchor port dot
        if let Some(rprog) = state.return_pulse_progress {
            paint_circle_stroke(
                painter,
                pos.port,
                4.0 + 10.0 * rprog,
                1.3,
                signal.return_line.alpha(0.65 * (1.0 - rprog)),
                None,
            );
        }
        paint_disc(
            painter,
            pos.port,
            3.2,
            pill_fill.alpha(card_opacity),
            1.2,
            if state.is_in_transit || state.retained_opacity > 0.1 {
                accent_line.alpha(0.85 * card_opacity)
            } else {
                medallion_rim.alpha(card_opacity)
            },
        );
    }

    // -------------------------------------------------- Active / 10s-Retained Provider Pills (Right)
    for (idx, pos) in layout.providers.iter().enumerate() {
        let Some(prov) = snapshot.providers.get(idx) else {
            continue;
        };
        let is_hov = hovered_provider == Some(pos.key.as_str());
        let state = provider_state_from_flights(flights, &pos.key, now_secs);
        let active_int = state.active_intensity;
        let ret_int = state.return_intensity;
        let error_int = state.error_intensity;
        let is_ret_dom = ret_int >= active_int * 0.60 && ret_int > 0.08;
        let (accent_halo, accent_line) = if error_int > active_int && error_int > 0.08 {
            (signal.error_halo, signal.error_line)
        } else if is_ret_dom {
            (signal.return_halo, signal.return_line)
        } else {
            (signal.outbound_halo, signal.outbound_line)
        };

        let card_opacity = if state.is_in_transit || is_hov {
            1.0
        } else if state.retention_remaining_secs.is_some() {
            (0.32 + 0.68 * state.retained_opacity).clamp(0.0, 1.0)
        } else {
            0.92
        };

        let border_col = if state.is_in_transit {
            accent_line.alpha(if dark { 0.85 } else { 0.78 })
        } else if is_hov {
            accent_line.alpha(0.65)
        } else if state.retained_opacity > 0.05 {
            accent_line.alpha((if dark { 0.45 } else { 0.40 }) * state.retained_opacity)
        } else {
            medallion_rim.alpha(medallion_rim.a * card_opacity)
        };

        paint_rounded_pill(
            painter,
            pos.pill_bounds,
            10.0,
            pill_fill.alpha(pill_fill.a * card_opacity),
            if state.is_in_transit || is_hov {
                1.35
            } else {
                1.0
            },
            border_col,
            None,
        );

        let (l, t, r, b) = pos.pill_bounds;
        let cy = (t + b) * 0.5;
        let has_model = prov.latest_model.is_some() && (b - t) >= 40.0;
        let title_y = if has_model { cy - 6.5 } else { cy };

        let dot_pt = Vec2::new(l + 14.0, title_y);
        if state.is_in_transit {
            paint_radial_glow(
                painter,
                dot_pt,
                7.5,
                accent_halo.alpha(if dark { 0.38 } else { 0.25 }),
            );
            paint_disc(painter, dot_pt, 3.6, accent_line, 0.0, clear);
        } else if state.retention_remaining_secs.is_some() {
            paint_disc(
                painter,
                dot_pt,
                3.4,
                accent_line.alpha(0.24 * card_opacity),
                1.3,
                accent_line.alpha(0.85 * card_opacity),
            );
        } else {
            paint_disc(
                painter,
                dot_pt,
                3.0,
                muted_ink.alpha(0.55 * card_opacity),
                0.0,
                clear,
            );
        }

        // Right-aligned key health ratio OR retention seconds
        let mut right_reserve = 10.0;
        if !state.is_in_transit
            && let Some(rem) = state.retention_remaining_secs
        {
            let secs = rem.ceil().max(1.0) as u32;
            let tag = format!("{secs}s");
            let tw = paint_canvas_label(
                painter,
                Vec2::new(r - 10.0, title_y),
                &tag,
                CanvasLabelStyle {
                    mono: true,
                    size_px: 10.0,
                    weight: weight(500),
                    color: muted_ink.alpha(0.82 * card_opacity),
                    align: CanvasAlign::Right,
                    tabular: true,
                },
            );
            right_reserve = tw + 16.0;
        } else if prov.total_keys > 0 {
            let ratio_str = format!("{}/{}", prov.healthy_keys, prov.total_keys);
            let ratio_col = if prov.healthy_keys == 0 {
                err_col
            } else if prov.healthy_keys < prov.total_keys {
                c(p.warn)
            } else if state.is_in_transit || is_hov {
                ok_col
            } else {
                muted_ink
            };
            let tw = paint_canvas_label(
                painter,
                Vec2::new(r - 10.0, title_y),
                &ratio_str,
                CanvasLabelStyle {
                    mono: true,
                    size_px: 10.0,
                    weight: weight(500),
                    color: ratio_col.alpha(0.88 * card_opacity),
                    align: CanvasAlign::Right,
                    tabular: true,
                },
            );
            right_reserve = tw + 16.0;
        }

        let text_x = l + 24.0;
        let title_avail_w = (r - text_x - right_reserve).max(24.0);
        paint_clamped_label(
            painter,
            Vec2::new(text_x, title_y),
            &prov.label,
            title_avail_w,
            CanvasLabelStyle {
                mono: false,
                size_px: 12.5,
                weight: if state.is_in_transit || is_hov {
                    weight(600)
                } else {
                    weight(500)
                },
                color: ink.alpha(card_opacity),
                align: CanvasAlign::Left,
                tabular: false,
            },
        );

        if has_model && let Some(model_name) = prov.latest_model.as_deref() {
            let sub_avail_w = (r - text_x - 10.0).max(24.0);
            let model_col = if state.is_in_transit {
                accent_line.alpha(0.92)
            } else {
                sub_ink.alpha(0.84 * card_opacity)
            };
            paint_clamped_label(
                painter,
                Vec2::new(text_x, cy + 7.5),
                model_name,
                sub_avail_w,
                CanvasLabelStyle {
                    mono: true,
                    size_px: 10.0,
                    weight: weight(400),
                    color: model_col,
                    align: CanvasAlign::Left,
                    tabular: false,
                },
            );
        }

        if !state.is_in_transit
            && let Some(frac) = state.retention_fraction
        {
            paint_retention_bar(
                painter,
                pos.pill_bounds,
                frac,
                ink.alpha((if dark { 0.08 } else { 0.06 }) * card_opacity),
                accent_line.alpha((if dark { 0.72 } else { 0.68 }) * card_opacity),
            );
        }

        // Left anchor port dot
        if let Some(prog) = state.pulse_progress {
            paint_circle_stroke(
                painter,
                pos.port,
                4.0 + 10.0 * prog,
                1.3,
                accent_line.alpha(0.65 * (1.0 - prog)),
                None,
            );
        }
        paint_disc(
            painter,
            pos.port,
            3.2,
            pill_fill.alpha(card_opacity),
            1.2,
            if state.is_in_transit || state.retained_opacity > 0.1 {
                accent_line.alpha(0.85 * card_opacity)
            } else {
                medallion_rim.alpha(card_opacity)
            },
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "standby pill helper bundles layout bounds, text, and precomputed theme colors"
)]
fn paint_standby_pill(
    painter: &mut Painter<'_>,
    bounds: (f32, f32, f32, f32),
    port: Vec2,
    title: &str,
    subtitle: &str,
    fill: Color,
    border: Color,
    dash: &[f32],
    title_col: Color,
    sub_col: Color,
) {
    paint_rounded_pill(painter, bounds, 10.0, fill, 1.0, border, Some(dash));
    let (l, t, r, b) = bounds;
    let cx = (l + r) * 0.5;
    let cy = (t + b) * 0.5;
    let max_w = (r - l - 20.0).max(24.0);
    paint_clamped_label(
        painter,
        Vec2::new(cx, cy - 6.5),
        title,
        max_w,
        CanvasLabelStyle {
            mono: false,
            size_px: 12.0,
            weight: weight(500),
            color: title_col.alpha(0.82),
            align: CanvasAlign::Center,
            tabular: false,
        },
    );
    paint_clamped_label(
        painter,
        Vec2::new(cx, cy + 7.5),
        subtitle,
        max_w,
        CanvasLabelStyle {
            mono: true,
            size_px: 10.0,
            weight: weight(400),
            color: sub_col.alpha(0.80),
            align: CanvasAlign::Center,
            tabular: true,
        },
    );
    paint_disc(painter, port, 3.0, fill, 1.0, border);
}
