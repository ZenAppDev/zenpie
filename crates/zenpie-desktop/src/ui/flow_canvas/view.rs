use super::engine::{AnimationCadence, FlowEngine, FlowFlight};
use super::paint::SignalPalette;
use super::scene::{FlowSceneArgs, NodeIconVisual, paint_scene};
use super::snapshot::{FlowSnapshot, build_snapshot, format_duration_ms_hud};
use super::{CANVAS_STAGE_HEIGHT_PX, FlowLayout, HoverTarget, METER_TICK_COUNT, Vec2};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, hairline_h, label, pointer_on_hover, state_layer_hover,
    surface_card, weight,
};
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::{
    parse_svg_icon, plugin_brand_color, plugin_icon_tint, render_plugin_icon,
};
use cpui::{Align, Color, Sizing, Ui};
use cpui_icons::IconName;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use zenpie_api::RequestPhase;

pub fn current_unix_ms() -> u64 {
    zenpie_x::now_unix_ms()
}

pub type CachedFlowLayout = ((u32, u32), FlowLayout);

pub fn layout_matches_snapshot(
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

pub fn ensure_cached_layout<'a>(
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
            let agents: Vec<&str> = snapshot.agents.iter().map(|a| a.key.as_str()).collect();
            let providers: Vec<&str> = snapshot.providers.iter().map(|p| p.key.as_str()).collect();
            (
                (w.to_bits(), h.to_bits()),
                FlowLayout::compute(w, h, &agents, &providers),
            )
        })
        .1
}

fn phase_signal_color(signal: &SignalPalette, phase: RequestPhase) -> Color {
    match phase {
        RequestPhase::Thinking => signal.thinking_line,
        RequestPhase::ToolCalling => signal.tool_line,
        RequestPhase::Answering => signal.return_line,
        _ => signal.outbound_line,
    }
}

#[derive(Debug)]
pub struct FlowCanvasView {
    pub engine: FlowEngine,
    pub epoch: Instant,
    pub hovered: Option<HoverTarget>,
    pub last_width: f32,
    pub cached_layout: Option<CachedFlowLayout>,
    pub cached_snapshot: Option<(u64, FlowSnapshot)>,
}

impl Default for FlowCanvasView {
    fn default() -> Self {
        Self {
            engine: FlowEngine::new(),
            epoch: Instant::now(),
            hovered: None,
            last_width: 0.0,
            cached_layout: None,
            cached_snapshot: None,
        }
    }
}

impl FlowCanvasView {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn render(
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
        let (halo_angle, flights, ripples) = (
            self.engine.halo_angle_deg(),
            self.engine.flights(),
            self.engine.ripples(),
        );

        let mut h = std::collections::hash_map::DefaultHasher::new();
        gateway_online.hash(&mut h);
        (now_ms / 1_000).hash(&mut h);
        live.traces.len().hash(&mut h);
        if let Some(first) = live.traces.first() {
            first.request_id.hash(&mut h);
            first.total_ms.hash(&mut h);
        }
        live.keypools.len().hash(&mut h);
        for kp in &live.keypools {
            kp.pool.hash(&mut h);
            kp.keys.len().hash(&mut h);
        }
        live.agents.len().hash(&mut h);
        live.providers.len().hash(&mut h);
        if let Some(fm) = live.usage.flow_metrics.as_ref() {
            fm.requests_last_min.hash(&mut h);
            fm.tok_per_sec.to_bits().hash(&mut h);
        }
        flights.len().hash(&mut h);
        for f in flights {
            f.request_id.hash(&mut h);
            std::mem::discriminant(&f.phase).hash(&mut h);
        }
        let snap_key = h.finish();
        let snapshot = if let Some((k, ref cached)) = self.cached_snapshot
            && k == snap_key
        {
            cached
        } else {
            &self
                .cached_snapshot
                .insert((
                    snap_key,
                    build_snapshot(live, flights, gateway_online, now_ms),
                ))
                .1
        };

        if matches!(
            cadence,
            AnimationCadence::ActiveLive | AnimationCadence::Exiting
        ) {
            ui.request_repaint_after(Duration::from_millis(if reduce_motion { 250 } else { 16 }));
        }

        let hovered = self.hovered.as_ref();
        let cached_layout = &mut self.cached_layout;
        let compact_header = self.last_width > 0.0 && self.last_width < 760.0;
        let mut clicked_trace = None;
        let mut canvas_rect = cpui::Rect::new(0.0, 0.0, 0.0, 0.0);
        let mut canvas_hovered = false;

        let resolve_icon = |plugin_id: Option<&str>, label_text: &str| -> NodeIconVisual {
            let svg = plugin_id.and_then(|pid| live.plugin_icon_svg(pid));
            let parsed = svg.and_then(parse_svg_icon);
            let tint = match plugin_id {
                Some(pid) if parsed.is_some() => c(plugin_icon_tint(pid, &palette, svg)),
                Some(pid) => c(plugin_brand_color(pid).unwrap_or(palette.accent_text())),
                None => c(palette.accent_text()),
            };
            let monogram = label_text
                .chars()
                .find(|ch| ch.is_alphanumeric())
                .map(|ch| ch.to_ascii_uppercase());
            NodeIconVisual {
                parsed,
                tint,
                monogram,
            }
        };
        let agent_icons: Vec<NodeIconVisual> = snapshot
            .agents
            .iter()
            .map(|a| resolve_icon(a.plugin_id.as_deref(), &a.label))
            .collect();
        let provider_icons: Vec<NodeIconVisual> = snapshot
            .providers
            .iter()
            .map(|pr| resolve_icon(pr.plugin_id.as_deref(), &pr.label))
            .collect();

        surface_card(ui, &palette).gap(0.0).show(|ui| {
            render_header_bar(
                ui,
                &palette,
                snapshot,
                flights,
                hovered,
                active_live,
                compact_header,
                now_secs,
            );
            hairline_h(ui, &palette);
            ui.column().w_fill().px(16.0).py(10.0).show(|ui| {
                ui.column()
                    .w_fill()
                    .h(CANVAS_STAGE_HEIGHT_PX)
                    .rounded(10.0)
                    .bg(c(palette.surface_container_low))
                    .overflow_hidden()
                    .show(|ui| {
                        let resp = ui
                            .canvas(Sizing::FILL, Sizing::FILL)
                            .aria_label("实时请求流拓扑画布")
                            .paint(|painter| {
                                let (w, h) = painter.size();
                                let layout = ensure_cached_layout(cached_layout, w, h, snapshot);
                                paint_scene(
                                    &FlowSceneArgs {
                                        palette,
                                        snapshot,
                                        layout,
                                        agent_icons: &agent_icons,
                                        provider_icons: &provider_icons,
                                        flights,
                                        ripples,
                                        halo_angle_deg: halo_angle,
                                        now_secs,
                                        hovered,
                                    },
                                    painter,
                                );
                            });
                        canvas_rect = resp.rect();
                        canvas_hovered = resp.hovered();
                    });
            });
            if !snapshot.ticker.is_empty() {
                hairline_h(ui, &palette);
                clicked_trace =
                    render_bottom_flow_strip(ui, &palette, snapshot, flights, live, now_secs);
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
            ensure_cached_layout(
                &mut self.cached_layout,
                canvas_rect.w,
                canvas_rect.h,
                snapshot,
            )
            .hit_test(Vec2::new(px - canvas_rect.x, py - canvas_rect.y))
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
pub fn render_header_bar(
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
        Some(HoverTarget::Agent(key)) => (
            signal.outbound_line,
            snapshot
                .agents
                .iter()
                .find(|a| &a.key == key)
                .map(|a| format!("{} · 近 {} 次请求", a.label, a.recent_requests))
                .unwrap_or_else(|| key.clone()),
        ),
        Some(HoverTarget::Provider(key)) => (
            signal.return_line,
            snapshot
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
                .unwrap_or_else(|| key.clone()),
        ),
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
        None if !snapshot.gateway_online => (c(p.error), "本地服务离线".into()),
        None if active_live => match flights.iter().rev().find(|f| f.is_active()) {
            Some(fl) => {
                let badge = fl.phase_badge(now_secs);
                let txt = if fl.model_label.is_empty() || badge.contains(&fl.model_label) {
                    badge
                } else {
                    format!("{badge} · {}", fl.model_label)
                };
                (phase_signal_color(&signal, fl.phase), txt)
            }
            None => (signal.return_line, "实时流转中".into()),
        },
        None if tel.requests_last_min > 0 => {
            (c(p.ok), format!("就绪 · {} req/min", tel.requests_last_min))
        }
        None => (c(p.text_tertiary()), String::new()),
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
        .show(|ui| {
            ui.row().items_center().gap(10.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "实时流转");
                if badge_label.is_empty() {
                    ui.row().size(7.0, 7.0).rounded_full().bg(dot_color);
                } else {
                    ui.row()
                        .max_w(280.0)
                        .px(9.0)
                        .py(3.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .bg(dot_color.alpha(if p.is_dark() { 0.14 } else { 0.10 }))
                        .items_center()
                        .gap(6.0)
                        .show(|ui| {
                            ui.row().size(6.0, 6.0).rounded_full().bg(dot_color);
                            ui.text(badge_label)
                                .mono()
                                .tabular_nums(true)
                                .text_size(11.0)
                                .font_weight(weight(500))
                                .text_color(c(p.text_secondary))
                                .truncate();
                        });
                }
            });
            ui.row().items_center().gap(16.0).show(|ui| {
                ui.row().items_center().gap(8.0).show(|ui| {
                    ui.row().items_baseline().gap(4.0).show(|ui| {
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
                        ui.row().items_center().gap(2.0).show(|ui| {
                            for idx in 0..METER_TICK_COUNT {
                                let seg_col = if tel.lit_ticks > 0 && idx + 1 == tel.lit_ticks {
                                    signal.return_line
                                } else if idx < tel.lit_ticks {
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

pub fn render_header_metric_sep(ui: &mut Ui<'_>, p: &Palette) {
    ui.column().w(1.0).h(14.0).bg(c(p.outline_variant()));
}

pub fn render_header_kv(ui: &mut Ui<'_>, p: &Palette, k: &str, v: &str) {
    ui.row().items_baseline().gap(6.0).show(|ui| {
        ui.text(k).text_size(11.0).text_color(c(p.text_tertiary()));
        ui.text(v)
            .mono()
            .tabular_nums(true)
            .text_size(12.0)
            .font_weight(weight(500))
            .text_color(c(p.text_primary));
    });
}

pub fn render_bottom_flow_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    snapshot: &FlowSnapshot,
    flights: &[FlowFlight],
    live: &LiveMatrix,
    now_secs: f64,
) -> Option<String> {
    let signal = SignalPalette::for_theme(*p);
    let hover_bg = state_layer_hover(p, false);
    let mut clicked_id = None;
    let tint_a = if p.is_dark() { 0.14 } else { 0.09 };

    ui.column().w_fill().py(4.0).show(|ui| {
        for (idx, item) in snapshot.ticker.iter().take(3).enumerate() {
            let matching = flights
                .iter()
                .rev()
                .find(|f| f.request_id == item.request_id && f.is_alive(now_secs));
            let (dot_col, tag_label, tag_fg, tag_bg) = match matching {
                Some(fl) if fl.is_active() => {
                    let col = phase_signal_color(&signal, fl.phase);
                    (
                        col,
                        fl.phase_badge(now_secs),
                        col,
                        col.alpha(if p.is_dark() { 0.16 } else { 0.10 }),
                    )
                }
                Some(fl) => {
                    let (col, txt) = if fl.is_cancelled() {
                        (signal.tool_line, "已取消")
                    } else if fl.is_error {
                        (signal.error_line, "失败")
                    } else {
                        (signal.return_line, "已完成")
                    };
                    (col, txt.into(), col, col.alpha(tint_a))
                }
                None if item.is_cancelled => {
                    let col = c(p.warn);
                    (col, "已取消".into(), col, col.alpha(tint_a))
                }
                None => (
                    if item.is_error {
                        c(p.error)
                    } else {
                        c(p.text_tertiary()).alpha(0.65)
                    },
                    "历史".into(),
                    c(p.text_tertiary()),
                    c_alpha(p.surface_container_high(), 0.55),
                ),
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
                    .show_with_response(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(10.0)
                            .show(|ui| {
                                ui.row().size(6.0, 6.0).rounded_full().bg(dot_col);
                                ui.row().w(58.0).show(|ui| {
                                    ui.text(&item.time_hms)
                                        .mono()
                                        .tabular_nums(true)
                                        .text_size(11.0)
                                        .text_color(c(p.text_tertiary()))
                                        .truncate();
                                });
                                ui.row().w(112.0).items_center().gap(6.0).show(|ui| {
                                    let svg = item
                                        .agent_plugin_id
                                        .as_deref()
                                        .and_then(|pid| live.plugin_icon_svg(pid));
                                    let tint = item
                                        .agent_plugin_id
                                        .as_deref()
                                        .map(|pid| plugin_icon_tint(pid, p, svg))
                                        .unwrap_or(p.text_secondary);
                                    render_plugin_icon(ui, svg, IconName::Terminal, 13.0, tint);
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
                                    .text_color(c(if item.is_error {
                                        p.error
                                    } else {
                                        p.text_primary
                                    }))
                                    .w_fill()
                                    .truncate();
                                ui.text(&item.provider_label)
                                    .text_size(11.0)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                        ui.row().items_center().gap(10.0).show(|ui| {
                            ui.row().w(52.0).justify_end().show(|ui| {
                                ui.text(&item.latency_label)
                                    .mono()
                                    .tabular_nums(true)
                                    .text_size(11.0)
                                    .text_align(Align::End)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                            ui.row().w(120.0).justify_end().show(|ui| {
                                ui.row()
                                    .min_w(64.0)
                                    .max_w(120.0)
                                    .px(8.0)
                                    .py(1.5)
                                    .rounded_full()
                                    .center()
                                    .bg(tag_bg)
                                    .show(|ui| {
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
