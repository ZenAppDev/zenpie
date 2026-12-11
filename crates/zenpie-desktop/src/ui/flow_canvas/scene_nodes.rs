//! Phase 0 CPUI scene node & hub renderer for `ui/flow_canvas`.
//!
//! Phase 1 (`cpui-overview-usage`) will restore full medallion bezel and hover tooltips from
//! `git show main:crates/zenpie-desktop/src/ui/flow_canvas/scene_nodes.rs`.

use cpui::{Font, Painter};

use super::engine::{
    RippleKind, agent_state_from_flights, hub_charge_from_flights, provider_state_from_flights,
    socket_flashes_from_flights,
};
use super::paint::paint_disc;
use super::scene::FlowSceneArgs;
use super::HoverTarget;
use crate::ui::components::c;

/// Paint the Center ZenPie Hub, ripples, left-arc Agent nodes, and right-arc Provider nodes.
pub(super) fn paint_hub_and_nodes(scene: &FlowSceneArgs<'_>, painter: &mut Painter<'_>) {
    let p = scene.palette;
    let layout = scene.layout;
    let accent = c(p.accent);
    let ok = c(p.ok);
    let err = c(p.error);
    let ink = c(p.text_primary);

    let (out_charge, ret_charge) = hub_charge_from_flights(scene.flights, scene.now_secs);
    let flashes = socket_flashes_from_flights(scene.flights, scene.now_secs);
    let _ = (out_charge, ret_charge, flashes, scene.bezel_angle_deg);

    for ripple in scene.ripples {
        if let Some(prog) = ripple.progress(scene.now_secs) {
            let color = match ripple.kind {
                RippleKind::Outbound => accent,
                RippleKind::Return => ok,
                RippleKind::Error => err,
            };
            painter.circle(
                (layout.hub_center.x, layout.hub_center.y),
                layout.hub_radius + prog * 24.0,
                1.2,
                color.alpha((1.0 - prog) * 0.5),
            );
        }
    }

    let hub_border = if matches!(scene.hovered, Some(HoverTarget::Hub)) {
        accent
    } else {
        c(p.border_strong)
    };
    paint_disc(painter, layout.hub_center, layout.hub_radius, c(p.canvas));
    painter.circle(
        (layout.hub_center.x, layout.hub_center.y),
        layout.hub_radius,
        1.5,
        hub_border,
    );
    painter.text(
        Font::ui(12.0).bold(),
        (layout.hub_center.x - 20.0, layout.hub_center.y - 7.0),
        "ZenPie",
        ink,
    );

    for node in &layout.agents {
        let st = agent_state_from_flights(scene.flights, &node.key, scene.now_secs);
        let col = if st.error_intensity > 0.1 {
            err
        } else if st.active_intensity > 0.05 {
            accent
        } else {
            c(p.text_tertiary)
        };
        paint_disc(painter, node.center, 4.5, col);
        let label = scene
            .snapshot
            .agents
            .iter()
            .find(|a| a.key == node.key)
            .map(|a| a.label.as_str())
            .unwrap_or(&node.key);
        painter.text(
            Font::ui(11.0),
            ((node.center.x - 84.0).max(8.0), node.center.y - 6.0),
            label,
            ink,
        );
    }

    for node in &layout.providers {
        let st = provider_state_from_flights(scene.flights, &node.key, scene.now_secs);
        let col = if st.error_intensity > 0.1 {
            err
        } else if st.active_intensity > 0.05 {
            ok
        } else {
            c(p.text_tertiary)
        };
        paint_disc(painter, node.center, 4.5, col);
        let label = scene
            .snapshot
            .providers
            .iter()
            .find(|pr| pr.key == node.key)
            .map(|pr| pr.label.as_str())
            .unwrap_or(&node.key);
        painter.text(
            Font::ui(11.0),
            (node.center.x + 10.0, node.center.y - 6.0),
            label,
            ink,
        );
    }
}
