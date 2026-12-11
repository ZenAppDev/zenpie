//! Phase 0 CPUI host view for the real-time `Agent <-> ZenPie <-> Model` orbital flow canvas.
//!
//! Phase 1 (`cpui-overview-usage`) will expand hover cards and 60fps smooth animations from
//! `git show main:crates/zenpie-desktop/src/ui/flow_canvas/view.rs`.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use cpui::{Sizing, Ui};

use super::engine::FlowEngine;
use super::scene::{FlowSceneArgs, paint_scene};
use super::snapshot::build_snapshot;
use super::{CANVAS_HEIGHT_PX, FlowLayout, HoverTarget, Vec2};
use crate::tokens::Palette;
use crate::ui::state::LiveMatrix;

/// Stateful CPUI view driving [`FlowEngine`] and rendering onto `Ui::canvas`.
#[derive(Debug)]
pub(in crate::ui) struct FlowCanvasView {
    engine: FlowEngine,
    epoch: Instant,
    hovered: Option<HoverTarget>,
}

impl Default for FlowCanvasView {
    fn default() -> Self {
        Self {
            engine: FlowEngine::new(),
            epoch: Instant::now(),
            hovered: None,
        }
    }
}

impl FlowCanvasView {
    /// Reset tracked flight state (called on workspace switch).
    pub(in crate::ui) fn reset(&mut self) {
        self.engine = FlowEngine::new();
        self.epoch = Instant::now();
        self.hovered = None;
    }

    /// Update snapshot + flight physics from `live` and render the orbital canvas.
    pub(in crate::ui) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        palette: Palette,
        live: &LiveMatrix,
        hide_accounts: bool,
    ) {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let now_secs = self.epoch.elapsed().as_secs_f64();

        self.engine.ingest_traces(&live.traces, now_secs, now_ms);
        self.engine.advance(now_secs);
        let _ = self.engine.has_active_motion(now_secs);

        let bezel = self.engine.bezel_angle_deg();
        let flights = self.engine.flights();
        let ripples = self.engine.ripples();
        let snapshot = build_snapshot(live, flights, hide_accounts, now_ms);
        let agent_keys: Vec<String> = snapshot.agents.iter().map(|a| a.key.clone()).collect();
        let provider_keys: Vec<String> = snapshot.providers.iter().map(|p| p.key.clone()).collect();
        let hovered = self.hovered.as_ref();

        ui.canvas(Sizing::FILL, CANVAS_HEIGHT_PX).paint(|painter| {
            let (w, h) = painter.size();
            let layout = FlowLayout::compute(w, h, &agent_keys, &provider_keys);
            let _ = layout.hit_test(Vec2::new(w * 0.5, h * 0.5));
            let args = FlowSceneArgs {
                palette,
                snapshot: &snapshot,
                layout: &layout,
                flights,
                ripples,
                bezel_angle_deg: bezel,
                now_secs,
                hovered,
            };
            paint_scene(&args, painter);
        });
    }
}
