//! Interactive CPUI `FlowCanvasView` rendering the real-time `Agent <-> ZenPie <-> Model`
//! orbital flow instrument with top-left telemetry HUD, top-right status/hover badge,
//! bottom-left progressive-fade live mini-ticker, and zero-idle-CPU on-demand animation.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpui::{Align, Sizing, Ui};

use super::engine::{FlowEngine, FlowFlight};
use super::paint::NeonPalette;
use super::scene::{FlowSceneArgs, paint_scene};
use super::snapshot::{FlowSnapshot, build_snapshot, format_duration_ms_hud};
use super::{CANVAS_HEIGHT_PX, FlowLayout, HoverTarget, METER_TICK_COUNT, Vec2};
use crate::tokens::Palette;
use crate::ui::components::{c, pointer_on_hover, weight};
use crate::ui::state::LiveMatrix;

fn current_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or_else(
        |_| zenpie_x::now_unix_secs().saturating_mul(1_000),
        |d| d.as_millis() as u64,
    )
}

/// Stateful CPUI view driving [`FlowEngine`] and rendering onto `Ui::canvas`.
///
/// Reset immediately when navigating away from `PageId::Requests` or hiding to tray
/// so idle CPU stays at `0.0%`.
#[derive(Debug)]
pub(in crate::ui) struct FlowCanvasView {
    engine: FlowEngine,
    epoch: Instant,
    hovered: Option<HoverTarget>,
    last_width: f32,
}

impl Default for FlowCanvasView {
    fn default() -> Self {
        Self {
            engine: FlowEngine::new(),
            epoch: Instant::now(),
            hovered: None,
            last_width: 0.0,
        }
    }
}

impl FlowCanvasView {
    /// Reset tracked flight state (called on page exit, workspace switch, or hide-to-tray).
    pub(in crate::ui) fn reset(&mut self) {
        self.engine = FlowEngine::new();
        self.epoch = Instant::now();
        self.hovered = None;
        self.last_width = 0.0;
    }

    /// Update snapshot + flight physics from `live` and render the orbital hero instrument.
    ///
    /// Returns `Some(request_id)` if the user clicked an item in the bottom-left mini-ticker.
    pub(in crate::ui) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        palette: Palette,
        reduce_motion: bool,
        live: &LiveMatrix,
        gateway_online: bool,
    ) -> Option<String> {
        let now_ms = current_unix_ms();
        let now_secs = self.epoch.elapsed().as_secs_f64();

        self.engine.ingest_traces(&live.traces, now_secs, now_ms);
        self.engine.advance(now_secs);
        let active_motion = self.engine.has_active_motion(now_secs);

        let bezel = self.engine.bezel_angle_deg();
        let flights = self.engine.flights();
        let ripples = self.engine.ripples();
        let snapshot = build_snapshot(live, flights, gateway_online, now_ms);

        // On-demand dirty-region animation: 60fps strictly while real flights/ripples are moving,
        // or a single one-shot wake when active orbital nodes expire back to standby (0% idle CPU).
        if !reduce_motion && active_motion {
            ui.request_repaint_after(Duration::from_millis(16));
        } else if let Some(deadline_ms) = snapshot.next_expiry_at_ms {
            let wait_ms = deadline_ms.saturating_sub(now_ms).saturating_add(120);
            ui.request_repaint_after(Duration::from_millis(wait_ms));
        }

        let agent_keys: Vec<String> = snapshot.agents.iter().map(|a| a.key.clone()).collect();
        let provider_keys: Vec<String> =
            snapshot.providers.iter().map(|pr| pr.key.clone()).collect();
        let hovered = self.hovered.as_ref();
        let dark = palette.is_dark();

        let surface_bg = if dark {
            c(0x131721).alpha(if palette.is_translucent() { 0.80 } else { 1.0 })
        } else {
            c(0xFAFBFD).alpha(if palette.is_translucent() { 0.86 } else { 1.0 })
        };

        let hide_ticker_narrow = self.last_width > 0.0 && self.last_width < 700.0;
        let mut clicked_trace: Option<String> = None;
        let mut canvas_rect = cpui::Rect::new(0.0, 0.0, 0.0, 0.0);
        let mut canvas_hovered = false;

        ui.column()
            .w_fill()
            .h(CANVAS_HEIGHT_PX)
            .rounded(14.0)
            .overflow_hidden()
            .bg(surface_bg)
            .border(
                1.0,
                c(palette.outline_variant()).alpha(if dark { 0.85 } else { 0.95 }),
            )
            .children(|ui| {
                let resp = ui
                    .canvas(Sizing::FILL, Sizing::FILL)
                    .aria_label("实时请求流拓扑画布")
                    .paint(|painter| {
                        let (w, h) = painter.size();
                        let layout = FlowLayout::compute(w, h, &agent_keys, &provider_keys);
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
                canvas_rect = resp.rect();
                canvas_hovered = resp.hovered();

                render_top_left_hud(ui, &palette, &snapshot);
                render_top_right_badge(
                    ui,
                    &palette,
                    &snapshot,
                    flights,
                    hovered,
                    active_motion,
                    now_secs,
                );
                if !hide_ticker_narrow {
                    clicked_trace = render_bottom_left_ticker(ui, &palette, &snapshot);
                }
            });

        if canvas_rect.w > 1.0 && canvas_rect.h > 1.0 {
            self.last_width = canvas_rect.w;
        }
        let next_hover = if canvas_hovered
            && canvas_rect.w > 1.0
            && canvas_rect.h > 1.0
            && let Some((px, py)) = ui.pointer()
        {
            let local = Vec2::new(px - canvas_rect.x, py - canvas_rect.y);
            let layout =
                FlowLayout::compute(canvas_rect.w, canvas_rect.h, &agent_keys, &provider_keys);
            layout.hit_test(local)
        } else {
            None
        };
        if self.hovered != next_hover {
            self.hovered = next_hover;
            ui.request_repaint();
        }

        clicked_trace
    }
}

/// Top-left integrated Telemetry HUD (`tok/s` + 24-bar precision tick meter + TTFT + Keys).
fn render_top_left_hud(ui: &mut Ui<'_>, p: &Palette, snapshot: &FlowSnapshot) {
    let tel = &snapshot.telemetry;
    let tps_display = if tel.tok_per_sec >= 100.0 {
        format!("{:.0}", tel.tok_per_sec)
    } else if tel.tok_per_sec >= 1.0 {
        format!("{:.0}", tel.tok_per_sec.round())
    } else {
        "0".into()
    };

    let latency_label = if tel.is_ttft {
        "首字延迟"
    } else {
        "平均延迟"
    };
    let latency_val = tel
        .ttft_ms
        .map(format_duration_ms_hud)
        .unwrap_or_else(|| "—".into());
    let keys_val = format!("{} / {}", tel.healthy_keys, tel.total_keys);

    ui.column()
        .absolute()
        .top(16.0)
        .left(20.0)
        .gap(10.0)
        .children(|ui| {
            ui.column().gap(4.0).children(|ui| {
                ui.row().items_baseline().gap(6.0).children(|ui| {
                    ui.text(tps_display)
                        .mono()
                        .tabular_nums(true)
                        .text_size(32.0)
                        .font_weight(weight(600))
                        .line_height(34.0)
                        .text_color(c(p.text_primary));
                    ui.text("tok/s")
                        .mono()
                        .text_size(12.0)
                        .font_weight(weight(400))
                        .text_color(c(p.text_tertiary()));
                });

                // 24-bar vertical precision meter
                ui.row().h(11.0).items_end().gap(2.5).children(|ui| {
                    for idx in 0..METER_TICK_COUNT {
                        let is_tip = tel.lit_ticks > 0 && idx + 1 == tel.lit_ticks;
                        let is_lit = idx < tel.lit_ticks;
                        let tick_h = if is_tip {
                            10.5
                        } else if idx % 6 == 0 {
                            8.5
                        } else {
                            6.5
                        };
                        let tick_color = if is_tip {
                            c(p.ok)
                        } else if is_lit {
                            c(p.text_primary).alpha(if p.is_dark() { 0.85 } else { 0.78 })
                        } else {
                            c(p.text_primary).alpha(if p.is_dark() { 0.14 } else { 0.12 })
                        };
                        ui.column().w(1.5).h(tick_h).rounded(0.75).bg(tick_color);
                    }
                });
            });

            ui.row().items_start().gap(20.0).children(|ui| {
                ui.column().gap(2.0).children(|ui| {
                    ui.text(latency_label)
                        .text_size(11.0)
                        .text_color(c(p.text_tertiary()));
                    ui.text(latency_val)
                        .mono()
                        .tabular_nums(true)
                        .text_size(13.0)
                        .font_weight(weight(500))
                        .text_color(c(p.text_primary));
                });
                ui.column().gap(2.0).children(|ui| {
                    ui.text("可用密钥")
                        .text_size(11.0)
                        .text_color(c(p.text_tertiary()));
                    ui.text(keys_val)
                        .mono()
                        .tabular_nums(true)
                        .text_size(13.0)
                        .font_weight(weight(500))
                        .text_color(c(p.text_primary));
                });
            });
        });
}

/// Top-right quiet status / hover telemetry badge.
fn render_top_right_badge(
    ui: &mut Ui<'_>,
    p: &Palette,
    snapshot: &FlowSnapshot,
    flights: &[FlowFlight],
    hovered: Option<&HoverTarget>,
    active_motion: bool,
    now_secs: f64,
) {
    let neon = NeonPalette::for_theme(*p);

    let (dot_color, badge_label) = match hovered {
        Some(HoverTarget::Agent(key)) => {
            let info = snapshot
                .agents
                .iter()
                .find(|a| &a.key == key)
                .map(|a| format!("{} · 近 {} 次请求", a.label, a.recent_requests))
                .unwrap_or_else(|| key.clone());
            (neon.outbound_tube, info)
        }
        Some(HoverTarget::Provider(key)) => {
            let info = snapshot
                .providers
                .iter()
                .find(|pr| &pr.key == key)
                .map(|pr| match (&pr.latest_model, pr.total_keys) {
                    (Some(m), total) if total > 0 => {
                        format!("{} · {} · {}/{} 密钥", pr.label, m, pr.healthy_keys, total)
                    }
                    (Some(m), _) => format!("{} · {}", pr.label, m),
                    (None, total) if total > 0 => {
                        format!("{} · {}/{} 可用密钥", pr.label, pr.healthy_keys, total)
                    }
                    (None, _) => format!("{} · 远程服务器", pr.label),
                })
                .unwrap_or_else(|| key.clone());
            (neon.return_tube, info)
        }
        Some(HoverTarget::Hub) => (
            if snapshot.gateway_online {
                neon.return_tube
            } else {
                c(p.error)
            },
            if snapshot.gateway_online {
                "ZenPie 本地服务 · 在线".into()
            } else {
                "ZenPie 本地服务 · 离线".into()
            },
        ),
        None => {
            if !snapshot.gateway_online {
                (c(p.error), "本地服务离线".into())
            } else if active_motion {
                let out_flight = flights.iter().rev().find(|f| f.is_outbound(now_secs));
                let ret_flight = flights.iter().rev().find(|f| f.is_returning(now_secs));
                match (out_flight, ret_flight) {
                    (Some(_), Some(_)) => (neon.return_tube, "双向实时流转中".into()),
                    (None, Some(rf)) if !rf.model_label.is_empty() => {
                        (neon.return_tube, format!("响应回传 ← {}", rf.model_label))
                    }
                    (None, Some(_)) => (neon.return_tube, "响应回传中".into()),
                    (Some(of), None) if !of.model_label.is_empty() => {
                        (neon.outbound_tube, format!("请求发出 → {}", of.model_label))
                    }
                    (Some(_), None) => (neon.outbound_tube, "请求发出中".into()),
                    (None, None) => (neon.return_tube, "实时流转中".into()),
                }
            } else if snapshot.telemetry.requests_last_min > 0 {
                (
                    c(p.ok),
                    format!("{} req/min", snapshot.telemetry.requests_last_min),
                )
            } else {
                (c(p.text_tertiary()), "等待请求 · 就绪".into())
            }
        }
    };

    ui.row()
        .absolute()
        .top(14.0)
        .right(16.0)
        .px(10.0)
        .py(4.0)
        .rounded_full()
        .bg(c(p.canvas).alpha(if p.is_dark() { 0.65 } else { 0.78 }))
        .border(1.0, c(p.outline_variant()).alpha(0.75))
        .items_center()
        .gap(6.0)
        .children(|ui| {
            ui.row().size(6.0, 6.0).rounded_full().bg(dot_color);
            ui.text(badge_label)
                .mono()
                .text_size(11.0)
                .text_color(c(p.text_secondary))
                .truncate();
        });
}

/// Bottom-left subtle fading live mini-ticker of the latest 3–4 real requests.
fn render_bottom_left_ticker(
    ui: &mut Ui<'_>,
    p: &Palette,
    snapshot: &FlowSnapshot,
) -> Option<String> {
    let mut clicked_id: Option<String> = None;

    ui.column()
        .absolute()
        .bottom(12.0)
        .left(20.0)
        .gap(3.0)
        .children(|ui| {
            if snapshot.ticker.is_empty() {
                if !snapshot.is_standby() {
                    ui.text("等待实时请求流入…")
                        .mono()
                        .text_size(11.0)
                        .text_color(c(p.text_tertiary()).alpha(0.68));
                }
                return;
            }

            let fade_alphas = [0.96_f32, 0.66, 0.42, 0.24];
            let hover_bg = c(p.hover).alpha(if p.is_dark() { 0.45 } else { 0.60 });
            for (idx, item) in snapshot.ticker.iter().take(4).enumerate() {
                let row_alpha = fade_alphas.get(idx).copied().unwrap_or(0.22);
                let target_color = if item.is_error { c(p.error) } else { c(p.ok) };
                ui.key(("flow-ticker-row", idx, &item.request_id), |ui| {
                    let (_, resp) = ui
                        .row()
                        .opacity(row_alpha)
                        .rounded(4.0)
                        .px(4.0)
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .gap(8.0)
                        .children_with_response(|ui| {
                            ui.row().w(54.0).children(|ui| {
                                ui.text(&item.time_hms)
                                    .mono()
                                    .tabular_nums(true)
                                    .text_size(11.0)
                                    .line_height(15.0)
                                    .text_color(c(p.text_tertiary()))
                                    .truncate();
                            });
                            ui.row().w(70.0).children(|ui| {
                                ui.text(&item.agent_label)
                                    .mono()
                                    .text_size(11.0)
                                    .line_height(15.0)
                                    .font_weight(weight(if idx == 0 { 600 } else { 400 }))
                                    .text_color(c(p.text_primary))
                                    .w_fill()
                                    .truncate();
                            });
                            ui.row().w(86.0).children(|ui| {
                                ui.text(&item.target_label)
                                    .mono()
                                    .text_size(11.0)
                                    .line_height(15.0)
                                    .text_color(target_color)
                                    .w_fill()
                                    .truncate();
                            });
                            ui.row().w(40.0).justify_end().children(|ui| {
                                ui.text(&item.latency_label)
                                    .mono()
                                    .tabular_nums(true)
                                    .text_size(11.0)
                                    .line_height(15.0)
                                    .text_align(Align::End)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        clicked_id = Some(item.request_id.clone());
                    }
                });
            }
        });

    clicked_id
}
