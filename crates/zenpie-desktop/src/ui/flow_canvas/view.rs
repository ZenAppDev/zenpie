//! Interactive CPUI `FlowCanvasView` rendering the modern ZenPie real-time flow topology card:
//! - Band 1: Integrated non-overlapping header + semantic live/retention status pill + tabular telemetry strip
//! - Band 2: Centered minimalist 3-column signal topology canvas (`AI 工具 <-> ZenPie <-> 模型供应商`)
//! - Band 3: Docked clickable live flow strip showing phase & 10-second retention countdown
//! - Smart low-CPU repaint cadence (`60fps` transit -> `250ms` hold -> `30fps` fade -> `0%` idle CPU).

use std::time::{Duration, Instant};

use cpui::{Align, Sizing, Ui};

use super::engine::{AnimationCadence, FlowEngine, FlowFlight};
use super::paint::SignalPalette;
use super::scene::{FlowSceneArgs, paint_scene};
use super::snapshot::{FlowSnapshot, build_snapshot, format_duration_ms_hud};
use super::{CANVAS_STAGE_HEIGHT_PX, FlowLayout, HoverTarget, METER_TICK_COUNT, Vec2};
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, label, pointer_on_hover, state_layer_hover, tonal_section, weight,
};
use crate::ui::state::LiveMatrix;

fn current_unix_ms() -> u64 {
    zenpie_x::now_unix_ms()
}

/// Stateful CPUI view driving [`FlowEngine`] and rendering the unified Live Flow Topology Card.
///
/// Reset immediately when navigating away from `PageId::Overview` or hiding to tray
/// so idle CPU stays at `0.0%`.
/// Cached `(width_bits, height_bits)` + computed [`FlowLayout`] reused across `paint_scene`
/// and pointer `hit_test` with zero per-frame key cloning on steady-state 60fps frames.
type CachedFlowLayout = ((u32, u32), FlowLayout);

fn layout_matches_snapshot(
    cached: &CachedFlowLayout,
    w: f32,
    h: f32,
    snapshot: &FlowSnapshot,
) -> bool {
    let ((cw, ch), layout) = cached;
    *cw == w.to_bits()
        && *ch == h.to_bits()
        && layout.agents.len() == snapshot.agents.len()
        && layout.providers.len() == snapshot.providers.len()
        && layout
            .agents
            .iter()
            .zip(&snapshot.agents)
            .all(|(pos, node)| pos.key == node.key)
        && layout
            .providers
            .iter()
            .zip(&snapshot.providers)
            .all(|(pos, node)| pos.key == node.key)
}

fn ensure_cached_layout<'a>(
    slot: &'a mut Option<CachedFlowLayout>,
    w: f32,
    h: f32,
    snapshot: &FlowSnapshot,
) -> &'a FlowLayout {
    if !slot
        .as_ref()
        .is_some_and(|c| layout_matches_snapshot(c, w, h, snapshot))
    {
        *slot = None;
    }
    &slot
        .get_or_insert_with(|| {
            let agent_keys: Vec<&str> = snapshot.agents.iter().map(|a| a.key.as_str()).collect();
            let provider_keys: Vec<&str> = snapshot
                .providers
                .iter()
                .map(|pr| pr.key.as_str())
                .collect();
            (
                (w.to_bits(), h.to_bits()),
                FlowLayout::compute(w, h, &agent_keys, &provider_keys),
            )
        })
        .1
}

#[derive(Debug)]
pub(in crate::ui) struct FlowCanvasView {
    engine: FlowEngine,
    epoch: Instant,
    hovered: Option<HoverTarget>,
    last_width: f32,
    cached_layout: Option<CachedFlowLayout>,
}

impl Default for FlowCanvasView {
    fn default() -> Self {
        Self {
            engine: FlowEngine::new(),
            epoch: Instant::now(),
            hovered: None,
            last_width: 0.0,
            cached_layout: None,
        }
    }
}

impl FlowCanvasView {
    /// Reset tracked flight state (called on leaving Overview/Requests, workspace switch, or hide-to-tray).
    pub(in crate::ui) fn reset(&mut self) {
        self.engine = FlowEngine::new();
        self.epoch = Instant::now();
        self.hovered = None;
        self.last_width = 0.0;
        self.cached_layout = None;
    }

    /// Update snapshot + flight/retention state from `live` and render the unified live flow card.
    ///
    /// Returns `Some(request_id)` if the user clicked an item in the bottom live flow strip.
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

        self.engine.sync_inflight(
            &live.usage.inflight,
            &live.usage.recent_terminal,
            now_secs,
            now_ms,
        );
        self.engine.advance(now_secs);
        let cadence = self.engine.repaint_cadence(now_secs);
        let active_live = self.engine.has_live_flights();

        let halo_angle = self.engine.halo_angle_deg();
        let flights = self.engine.flights();
        let ripples = self.engine.ripples();
        let snapshot = build_snapshot(live, flights, gateway_online, now_ms);

        // Adaptive zero-idle-CPU repaint schedule
        match cadence {
            AnimationCadence::ActiveLive | AnimationCadence::Exiting if !reduce_motion => {
                ui.request_repaint_after(Duration::from_millis(16));
            }
            AnimationCadence::ActiveLive | AnimationCadence::Exiting => {
                ui.request_repaint_after(Duration::from_millis(250));
            }
            AnimationCadence::Idle => {}
        }

        let hovered = self.hovered.as_ref();
        let cached_layout = &mut self.cached_layout;
        let dark = palette.is_dark();

        let stage_bg = if dark {
            c(0x11151E).alpha(if palette.is_translucent() { 0.52 } else { 0.72 })
        } else {
            c(0xF6F8FB).alpha(if palette.is_translucent() { 0.62 } else { 0.88 })
        };

        let compact_header = self.last_width > 0.0 && self.last_width < 760.0;
        let mut clicked_trace: Option<String> = None;
        let mut canvas_rect = cpui::Rect::new(0.0, 0.0, 0.0, 0.0);
        let mut canvas_hovered = false;

        let stage_border = c(palette.outline_variant()).alpha(if dark { 0.42 } else { 0.65 });

        tonal_section(ui, &palette).children(|ui| {
            // Band 1: Integrated Header + Status Pill + Tabular Telemetry
            render_header_bar(
                ui,
                &palette,
                &snapshot,
                flights,
                hovered,
                active_live,
                compact_header,
                now_secs,
            );

            hairline_h(ui, &palette);

            // Band 2: Unobstructed Centered Signal Topology Stage (explicit height for CPUI)
            ui.column().w_fill().px(12.0).py(10.0).children(|ui| {
                ui.column()
                    .w_fill()
                    .h(CANVAS_STAGE_HEIGHT_PX)
                    .rounded(10.0)
                    .bg(stage_bg)
                    .border(1.0, stage_border)
                    .overflow_hidden()
                    .children(|ui| {
                        let resp = ui
                            .canvas(Sizing::FILL, Sizing::FILL)
                            .aria_label("实时请求流拓扑画布")
                            .paint(|painter| {
                                let (w, h) = painter.size();
                                let layout = ensure_cached_layout(cached_layout, w, h, &snapshot);
                                let args = FlowSceneArgs {
                                    palette,
                                    snapshot: &snapshot,
                                    layout,
                                    flights,
                                    ripples,
                                    halo_angle_deg: halo_angle,
                                    now_secs,
                                    hovered,
                                };
                                paint_scene(&args, painter);
                            });
                        canvas_rect = resp.rect();
                        canvas_hovered = resp.hovered();
                    });
            });

            // Band 3: Docked Live Flow Strip (latest 3 traces with live/retention badges)
            if !snapshot.ticker.is_empty() {
                hairline_h(ui, &palette);
                clicked_trace =
                    render_bottom_flow_strip(ui, &palette, &snapshot, flights, now_secs);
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
            let layout = ensure_cached_layout(
                &mut self.cached_layout,
                canvas_rect.w,
                canvas_rect.h,
                &snapshot,
            );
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

#[expect(
    clippy::too_many_arguments,
    reason = "integrated header combines live phase status, hover info, and telemetry"
)]
fn render_header_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    snapshot: &FlowSnapshot,
    flights: &[FlowFlight],
    hovered: Option<&HoverTarget>,
    active_live: bool,
    compact: bool,
    now_secs: f64,
) {
    let signal = SignalPalette::for_theme(*p);
    let tel = &snapshot.telemetry;

    let (dot_color, badge_label) = match hovered {
        Some(HoverTarget::Agent(key)) => {
            let info = snapshot
                .agents
                .iter()
                .find(|a| &a.key == key)
                .map(|a| format!("{} · 近 {} 次请求", a.label, a.recent_requests))
                .unwrap_or_else(|| key.clone());
            (signal.outbound_line, info)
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
                        format!("{} · {}/{} 密钥", pr.label, pr.healthy_keys, total)
                    }
                    (None, _) => pr.label.clone(),
                })
                .unwrap_or_else(|| key.clone());
            (signal.return_line, info)
        }
        Some(HoverTarget::Hub) => (
            if snapshot.gateway_online {
                signal.return_line
            } else {
                c(p.error)
            },
            if snapshot.gateway_online {
                "ZenPie 本地网关 · 运行中".into()
            } else {
                "ZenPie 本地网关 · 离线".into()
            },
        ),
        None => {
            if !snapshot.gateway_online {
                (c(p.error), "本地服务离线".into())
            } else if active_live {
                let live_fl = flights.iter().rev().find(|f| f.is_active());
                if let Some(fl) = live_fl {
                    let col = match fl.phase {
                        zenpie_api::RequestPhase::Thinking => signal.thinking_line,
                        zenpie_api::RequestPhase::ToolCalling => signal.tool_line,
                        zenpie_api::RequestPhase::Answering => signal.return_line,
                        _ => signal.outbound_line,
                    };
                    let badge = fl.phase_badge(now_secs);
                    let txt = if fl.model_label.is_empty() || badge.contains(&fl.model_label) {
                        badge
                    } else {
                        format!("{badge} · {}", fl.model_label)
                    };
                    (col, txt)
                } else {
                    (signal.return_line, "实时流转中".into())
                }
            } else if tel.requests_last_min > 0 {
                (c(p.ok), format!("就绪 · {} req/min", tel.requests_last_min))
            } else {
                (c(p.text_tertiary()), "就绪 · 等待请求".into())
            }
        }
    };

    let tps_display = if tel.tok_per_sec >= 1.0 {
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
    let keys_val = format!("{}/{}", tel.healthy_keys, tel.total_keys);

    ui.row()
        .w_fill()
        .px(18.0)
        .py(11.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            // Left: Title + live semantic status badge
            ui.row().items_center().gap(10.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "实时流转");
                ui.row()
                    .max_w(280.0)
                    .px(9.0)
                    .py(3.0)
                    .rounded_full()
                    .bg(dot_color.alpha(if p.is_dark() { 0.14 } else { 0.10 }))
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        ui.row().size(6.0, 6.0).rounded_full().bg(dot_color);
                        ui.text(badge_label)
                            .mono()
                            .tabular_nums(true)
                            .text_size(11.0)
                            .font_weight(weight(500))
                            .text_color(c(p.text_secondary))
                            .truncate();
                    });
            });

            // Right: Clean tabular telemetry metrics
            ui.row().items_center().gap(16.0).children(|ui| {
                // tok/s + sleek 12-segment horizontal micro-meter
                ui.row().items_center().gap(8.0).children(|ui| {
                    ui.row().items_baseline().gap(4.0).children(|ui| {
                        ui.text(tps_display)
                            .mono()
                            .tabular_nums(true)
                            .text_size(15.0)
                            .font_weight(weight(600))
                            .text_color(c(p.text_primary));
                        ui.text("tok/s")
                            .mono()
                            .text_size(11.0)
                            .text_color(c(p.text_tertiary()));
                    });
                    if !compact {
                        ui.row().items_center().gap(2.0).children(|ui| {
                            for idx in 0..METER_TICK_COUNT {
                                let is_lit = idx < tel.lit_ticks;
                                let is_tip = tel.lit_ticks > 0 && idx + 1 == tel.lit_ticks;
                                let seg_col = if is_tip {
                                    signal.return_line
                                } else if is_lit {
                                    signal.outbound_line.alpha(if p.is_dark() {
                                        0.85
                                    } else {
                                        0.78
                                    })
                                } else {
                                    c(p.text_primary).alpha(if p.is_dark() { 0.12 } else { 0.10 })
                                };
                                ui.row().w(3.0).h(8.0).rounded(1.5).bg(seg_col);
                            }
                        });
                    }
                });

                render_header_metric_sep(ui, p);
                render_header_kv(ui, p, latency_label, &latency_val);
                render_header_metric_sep(ui, p);
                render_header_kv(ui, p, "可用密钥", &keys_val);
                if !compact {
                    render_header_metric_sep(ui, p);
                    render_header_kv(ui, p, "近 1 分钟", &format!("{} 次", tel.requests_last_min));
                }
            });
        });
}

fn render_header_metric_sep(ui: &mut Ui<'_>, p: &Palette) {
    ui.column().w(1.0).h(14.0).bg(c(p.outline_variant()));
}

fn render_header_kv(ui: &mut Ui<'_>, p: &Palette, k: &str, v: &str) {
    ui.row().items_baseline().gap(6.0).children(|ui| {
        ui.text(k).text_size(11.0).text_color(c(p.text_tertiary()));
        ui.text(v)
            .mono()
            .tabular_nums(true)
            .text_size(12.0)
            .font_weight(weight(500))
            .text_color(c(p.text_primary));
    });
}

/// Docked bottom live flow strip showing up to 3 latest requests with live / 10s-retention badges.
fn render_bottom_flow_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    snapshot: &FlowSnapshot,
    flights: &[FlowFlight],
    now_secs: f64,
) -> Option<String> {
    let signal = SignalPalette::for_theme(*p);
    let hover_bg = state_layer_hover(p, false);
    let mut clicked_id: Option<String> = None;

    ui.column().w_fill().py(4.0).children(|ui| {
        for (idx, item) in snapshot.ticker.iter().take(3).enumerate() {
            let matching_flight = flights
                .iter()
                .rev()
                .find(|f| f.request_id == item.request_id && f.is_alive(now_secs));

            let (dot_col, tag_label, tag_fg, tag_bg) = if let Some(fl) = matching_flight {
                if fl.is_active() {
                    let col = match fl.phase {
                        zenpie_api::RequestPhase::Thinking => signal.thinking_line,
                        zenpie_api::RequestPhase::ToolCalling => signal.tool_line,
                        zenpie_api::RequestPhase::Answering => signal.return_line,
                        _ => signal.outbound_line,
                    };
                    (
                        col,
                        fl.phase_badge(now_secs),
                        col,
                        col.alpha(if p.is_dark() { 0.16 } else { 0.10 }),
                    )
                } else {
                    let (col, text) = if fl.is_cancelled() {
                        (signal.tool_line, "已取消")
                    } else if fl.is_error {
                        (signal.error_line, "失败")
                    } else {
                        (signal.return_line, "已完成")
                    };
                    (
                        col,
                        text.to_string(),
                        col,
                        col.alpha(if p.is_dark() { 0.14 } else { 0.09 }),
                    )
                }
            } else if item.is_cancelled {
                let col = c(p.warn);
                (
                    col,
                    "已取消".to_string(),
                    col,
                    col.alpha(if p.is_dark() { 0.14 } else { 0.09 }),
                )
            } else {
                let col = if item.is_error {
                    c(p.error)
                } else {
                    c(p.text_tertiary()).alpha(0.65)
                };
                (
                    col,
                    "历史".to_string(),
                    c(p.text_tertiary()),
                    c_alpha(p.surface_container_high(), 0.55),
                )
            };

            ui.key(("flow-strip-row", idx, &item.request_id), |ui| {
                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(30.0)
                    .px(18.0)
                    .hover(|s| s.bg(hover_bg))
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children_with_response(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(10.0)
                            .children(|ui| {
                                ui.row().size(6.0, 6.0).rounded_full().bg(dot_col);
                                ui.row().w(58.0).children(|ui| {
                                    ui.text(&item.time_hms)
                                        .mono()
                                        .tabular_nums(true)
                                        .text_size(11.0)
                                        .text_color(c(p.text_tertiary()))
                                        .truncate();
                                });
                                ui.row().w(96.0).children(|ui| {
                                    ui.text(&item.agent_label)
                                        .text_size(12.0)
                                        .font_weight(weight(500))
                                        .text_color(c(p.text_primary))
                                        .w_fill()
                                        .truncate();
                                });
                                ui.text("→")
                                    .mono()
                                    .text_size(11.0)
                                    .text_color(c(p.text_tertiary()));
                                ui.text(&item.target_label)
                                    .mono()
                                    .text_size(11.5)
                                    .font_weight(weight(500))
                                    .text_color(if item.is_error {
                                        c(p.error)
                                    } else {
                                        c(p.text_primary)
                                    })
                                    .w_fill()
                                    .truncate();
                                ui.text(&item.provider_label)
                                    .text_size(11.0)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });

                        ui.row().items_center().gap(10.0).children(|ui| {
                            ui.row().w(52.0).justify_end().children(|ui| {
                                ui.text(&item.latency_label)
                                    .mono()
                                    .tabular_nums(true)
                                    .text_size(11.0)
                                    .text_align(Align::End)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                            ui.row().w(120.0).justify_end().children(|ui| {
                                ui.row()
                                    .min_w(64.0)
                                    .max_w(120.0)
                                    .px(8.0)
                                    .py(1.5)
                                    .rounded_full()
                                    .center()
                                    .bg(tag_bg)
                                    .children(|ui| {
                                        ui.text(tag_label)
                                            .mono()
                                            .tabular_nums(true)
                                            .text_size(10.0)
                                            .font_weight(weight(500))
                                            .text_color(tag_fg)
                                            .truncate();
                                    });
                            });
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
