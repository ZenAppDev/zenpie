//! Interactive GPUI `FlowCanvasView` and `ShellView::live_flow_canvas` integration hook.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::engine::FlowEngine;
use super::paint::NeonPalette;
use super::scene::{FlowSceneArgs, paint_scene};
use super::snapshot::{FlowSnapshot, build_snapshot, format_duration_ms_hud};
use super::{CANVAS_HEIGHT_PX, FlowLayout, HoverTarget, METER_TICK_COUNT, Vec2};
use crate::tokens::Palette;
use crate::ui::ShellView;
use crate::ui::components::{c, scaled_rem, weight};
use crate::ui::state::LiveMatrix;

/// Self-contained interactive GPUI view rendering the real-time orbital flow instrument.
///
/// Held strongly on `ShellView.flow_canvas_view` strictly while `PageId::Requests` is active;
/// cleared immediately on page exit or window close so idle CPU/GPU stays 0%.
fn current_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or_else(
        |_| zenpie_x::now_unix_secs().saturating_mul(1_000),
        |d| d.as_millis() as u64,
    )
}

pub(in crate::ui) struct FlowCanvasView {
    shell: WeakEntity<ShellView>,
    palette: Palette,
    reduce_motion: bool,
    snapshot: FlowSnapshot,
    engine: FlowEngine,
    epoch: Instant,
    hovered: Option<HoverTarget>,
    last_bounds: Rc<Cell<Bounds<Pixels>>>,
    had_active_flights: bool,
    expiry_timer_deadline_ms: Option<u64>,
    _expiry_task: Option<Task<()>>,
}

impl FlowCanvasView {
    fn new(
        shell: WeakEntity<ShellView>,
        palette: Palette,
        reduce_motion: bool,
        live: &LiveMatrix,
        gateway_online: bool,
    ) -> Self {
        let now_unix_ms = current_unix_ms();
        let mut engine = FlowEngine::new();
        let _ = engine.ingest_traces(&live.traces, 0.0, now_unix_ms);
        engine.advance(0.0);
        let snapshot = build_snapshot(live, engine.flights(), gateway_online, now_unix_ms);
        let had_active_flights = !engine.flights().is_empty();
        Self {
            shell,
            palette,
            reduce_motion,
            snapshot,
            engine,
            epoch: Instant::now(),
            hovered: None,
            last_bounds: Rc::new(Cell::new(Bounds::default())),
            had_active_flights,
            expiry_timer_deadline_ms: None,
            _expiry_task: None,
        }
    }

    fn sync(
        &mut self,
        palette: Palette,
        reduce_motion: bool,
        live: &LiveMatrix,
        gateway_online: bool,
    ) -> bool {
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.reduce_motion != reduce_motion {
            self.reduce_motion = reduce_motion;
            changed = true;
        }
        let now_secs = self.epoch.elapsed().as_secs_f64();
        let now_unix_ms = current_unix_ms();
        if self
            .engine
            .ingest_traces(&live.traces, now_secs, now_unix_ms)
        {
            changed = true;
        }
        self.engine.advance(now_secs);
        self.had_active_flights = !self.engine.flights().is_empty();
        let next_snapshot =
            build_snapshot(live, self.engine.flights(), gateway_online, now_unix_ms);
        if self.snapshot != next_snapshot {
            self.snapshot = next_snapshot;
            changed = true;
        }
        changed
    }

    fn schedule_expiry_refresh_if_needed(&mut self, cx: &mut Context<Self>) {
        let Some(deadline_ms) = self.snapshot.next_expiry_at_ms else {
            self.expiry_timer_deadline_ms = None;
            self._expiry_task = None;
            return;
        };
        if self.expiry_timer_deadline_ms == Some(deadline_ms) {
            return;
        }
        self.expiry_timer_deadline_ms = Some(deadline_ms);
        let now_ms = current_unix_ms();
        let wait_ms = deadline_ms.saturating_sub(now_ms).saturating_add(120);
        let shell = self.shell.clone();
        self._expiry_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(wait_ms))
                .await;
            let _ = this.update(cx, |view, _| {
                view.expiry_timer_deadline_ms = None;
                view._expiry_task = None;
            });
            if let Some(shell) = shell.upgrade() {
                shell.update(cx, |_, cx| cx.notify());
            }
        }));
    }

    fn schedule_animation_if_needed(
        &mut self,
        active_motion: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let window_engaged = window.is_window_active() || window.is_window_hovered();
        if self.reduce_motion || !window_engaged || !active_motion {
            return;
        }

        let entity = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = entity.update(cx, |_, cx| cx.notify());
        });
    }

    /// Top-left integrated Telemetry HUD (`tok/s` + 24-bar precision tick meter + TTFT + Keys).
    fn render_top_left_hud(&self, cx: &App) -> Div {
        let p = &self.palette;
        let tel = &self.snapshot.telemetry;
        let mono_family = cx.theme().mono_font_family.clone();
        let tnum = FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]));

        let tps_display = if tel.tok_per_sec >= 100.0 {
            format!("{:.0}", tel.tok_per_sec)
        } else if tel.tok_per_sec >= 1.0 {
            format!("{:.0}", tel.tok_per_sec.round())
        } else {
            "0".into()
        };

        let mut meter = div().flex().items_end().gap(px(2.5)).h(px(11.));
        for idx in 0..METER_TICK_COUNT {
            let is_tip = tel.lit_ticks > 0 && idx + 1 == tel.lit_ticks;
            let is_lit = idx < tel.lit_ticks;
            let tick_h = if is_tip {
                px(10.5)
            } else if idx % 6 == 0 {
                px(8.5)
            } else {
                px(6.5)
            };
            let tick_color = if is_tip {
                c(p.ok)
            } else if is_lit {
                c(p.text_primary).alpha(if p.is_dark() { 0.85 } else { 0.78 })
            } else {
                c(p.text_primary).alpha(if p.is_dark() { 0.14 } else { 0.12 })
            };
            meter = meter.child(div().w(px(1.5)).h(tick_h).rounded(px(0.75)).bg(tick_color));
        }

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

        div()
            .absolute()
            .top(px(16.))
            .left(px(20.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family(mono_family.clone())
                                    .font_features(tnum.clone())
                                    .text_size(scaled_rem(32.))
                                    .font_weight(weight(600))
                                    .line_height(scaled_rem(34.))
                                    .text_color(c(p.text_primary))
                                    .child(tps_display),
                            )
                            .child(
                                div()
                                    .font_family(mono_family.clone())
                                    .text_size(scaled_rem(12.))
                                    .font_weight(weight(400))
                                    .text_color(c(p.text_tertiary()))
                                    .child("tok/s"),
                            ),
                    )
                    .child(meter),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(scaled_rem(11.))
                                    .text_color(c(p.text_tertiary()))
                                    .child(latency_label),
                            )
                            .child(
                                div()
                                    .font_family(mono_family.clone())
                                    .font_features(tnum.clone())
                                    .text_size(scaled_rem(13.))
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .child(latency_val),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(scaled_rem(11.))
                                    .text_color(c(p.text_tertiary()))
                                    .child("可用密钥"),
                            )
                            .child(
                                div()
                                    .font_family(mono_family)
                                    .font_features(tnum)
                                    .text_size(scaled_rem(13.))
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .child(keys_val),
                            ),
                    ),
            )
    }

    /// Top-right quiet status / hover telemetry badge.
    fn render_top_right_badge(&self, active_motion: bool, now_secs: f64, cx: &App) -> Div {
        let p = &self.palette;
        let neon = NeonPalette::for_theme(*p);
        let mono_family = cx.theme().mono_font_family.clone();

        let (dot_color, label) = match &self.hovered {
            Some(HoverTarget::Agent(key)) => {
                let info = self
                    .snapshot
                    .agents
                    .iter()
                    .find(|a| &a.key == key)
                    .map(|a| format!("{} · 近 {} 次请求", a.label, a.recent_requests))
                    .unwrap_or_else(|| key.clone());
                (neon.outbound_tube, info)
            }
            Some(HoverTarget::Provider(key)) => {
                let info = self
                    .snapshot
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
                if self.snapshot.gateway_online {
                    neon.return_tube
                } else {
                    c(p.error)
                },
                if self.snapshot.gateway_online {
                    "ZenPie 本地服务 · 在线".into()
                } else {
                    "ZenPie 本地服务 · 离线".into()
                },
            ),
            None => {
                if !self.snapshot.gateway_online {
                    (c(p.error), "本地服务离线".into())
                } else if active_motion {
                    let flights = self.engine.flights();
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
                } else if self.snapshot.telemetry.requests_last_min > 0 {
                    (
                        c(p.ok),
                        format!("{} req/min", self.snapshot.telemetry.requests_last_min),
                    )
                } else {
                    (c(p.text_tertiary()), "等待请求 · 就绪".into())
                }
            }
        };

        div()
            .absolute()
            .top(px(14.))
            .right(px(16.))
            .px(px(10.))
            .py(px(4.))
            .rounded_full()
            .bg(c(p.canvas).alpha(if p.is_dark() { 0.65 } else { 0.78 }))
            .border_1()
            .border_color(c(p.outline_variant()).alpha(0.75))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().size(px(6.)).rounded_full().bg(dot_color))
            .child(
                div()
                    .font_family(mono_family)
                    .text_size(scaled_rem(11.))
                    .text_color(c(p.text_secondary))
                    .whitespace_nowrap()
                    .child(label),
            )
    }

    /// Bottom-left subtle fading live mini-ticker of the latest 3–4 real requests.
    fn render_bottom_left_ticker(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let mono_family = cx.theme().mono_font_family.clone();
        let tnum = FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]));

        let mut stack = div()
            .absolute()
            .bottom(px(12.))
            .left(px(20.))
            .flex()
            .flex_col()
            .gap(px(3.));

        if self.snapshot.ticker.is_empty() {
            if self.snapshot.is_standby() {
                return stack;
            }
            return stack.child(
                div()
                    .font_family(mono_family)
                    .text_size(scaled_rem(11.))
                    .text_color(c(p.text_tertiary()).alpha(0.68))
                    .child("等待实时请求流入…"),
            );
        }

        let fade_alphas = [0.96_f32, 0.66, 0.42, 0.24];
        for (idx, item) in self.snapshot.ticker.iter().take(4).enumerate() {
            let row_alpha = fade_alphas.get(idx).copied().unwrap_or(0.22);
            let req_id = item.request_id.clone();
            let target_color = if item.is_error { c(p.error) } else { c(p.ok) };

            stack = stack.child(
                div()
                    .id(SharedString::from(format!("flow-ticker-row-{idx}")))
                    .opacity(row_alpha)
                    .cursor_pointer()
                    .rounded(px(4.))
                    .px(px(4.))
                    .mx(px(-4.))
                    .hover(|d| d.opacity(1.0))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .font_family(mono_family.clone())
                    .font_features(tnum.clone())
                    .text_size(scaled_rem(11.))
                    .line_height(scaled_rem(15.))
                    .child(
                        div()
                            .w(px(54.))
                            .flex_none()
                            .text_color(c(p.text_tertiary()))
                            .child(item.time_hms.clone()),
                    )
                    .child(
                        div()
                            .w(px(70.))
                            .flex_none()
                            .font_weight(weight(if idx == 0 { 600 } else { 400 }))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(item.agent_label.clone()),
                    )
                    .child(
                        div()
                            .w(px(86.))
                            .flex_none()
                            .text_color(target_color)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(item.target_label.clone()),
                    )
                    .child(
                        div()
                            .w(px(40.))
                            .flex_none()
                            .text_right()
                            .text_color(c(p.text_secondary))
                            .child(item.latency_label.clone()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(shell) = this.shell.upgrade() {
                            let id = req_id.clone();
                            shell.update(cx, |shell, cx| {
                                shell.select_trace(Some(id), cx);
                            });
                        }
                    })),
            );
        }

        stack
    }
}

impl Render for FlowCanvasView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now_secs = self.epoch.elapsed().as_secs_f64();
        self.engine.advance(now_secs);
        let has_flights = !self.engine.flights().is_empty();
        if self.had_active_flights && !has_flights {
            self.had_active_flights = false;
            if let Some(shell) = self.shell.upgrade() {
                let shell_weak = shell.downgrade();
                cx.defer(move |cx| {
                    if let Some(s) = shell_weak.upgrade() {
                        s.update(cx, |_, cx| cx.notify());
                    }
                });
            }
        } else {
            self.had_active_flights = has_flights;
        }
        let active_motion = self.engine.has_active_motion(now_secs);
        self.schedule_animation_if_needed(active_motion, window, cx);
        self.schedule_expiry_refresh_if_needed(cx);

        let p = self.palette;
        let dark = p.is_dark();
        let snapshot = self.snapshot.clone();
        let flights = self.engine.flights().to_vec();
        let ripples = self.engine.ripples().to_vec();
        let bezel_angle = self.engine.bezel_angle_deg();
        let hovered = self.hovered.clone();
        let last_bounds = self.last_bounds.clone();
        let ui_font = cx.theme().font_family.clone();
        let mono_font = cx.theme().mono_font_family.clone();

        let surface_bg = if dark {
            c(0x131721).opacity(if p.is_translucent() { 0.80 } else { 1.0 })
        } else {
            c(0xFAFBFD).opacity(if p.is_translucent() { 0.86 } else { 1.0 })
        };

        let vector_canvas = canvas(
            move |bounds, _window, _cx| {
                last_bounds.set(bounds);
                let agent_keys: Vec<String> =
                    snapshot.agents.iter().map(|a| a.key.clone()).collect();
                let provider_keys: Vec<String> =
                    snapshot.providers.iter().map(|pr| pr.key.clone()).collect();
                let layout = FlowLayout::compute(
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                    &agent_keys,
                    &provider_keys,
                );
                (snapshot, layout)
            },
            move |bounds, (snapshot, layout), window, cx| {
                let scene = FlowSceneArgs {
                    bounds,
                    palette: p,
                    snapshot: &snapshot,
                    layout: &layout,
                    flights: &flights,
                    ripples: &ripples,
                    bezel_angle_deg: bezel_angle,
                    now_secs,
                    hovered: hovered.as_ref(),
                    ui_font,
                    mono_font,
                };
                paint_scene(&scene, window, cx);
            },
        )
        .size_full();

        let hide_ticker_narrow = f32::from(self.last_bounds.get().size.width) > 0.0
            && f32::from(self.last_bounds.get().size.width) < 700.0;

        div()
            .id("live-flow-canvas-hero")
            .relative()
            .w_full()
            .h(px(CANVAS_HEIGHT_PX))
            .flex_none()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(surface_bg)
            .border_1()
            .border_color(c(p.outline_variant()).opacity(if dark { 0.85 } else { 0.95 }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let b = this.last_bounds.get();
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                if w <= 1.0 || h <= 1.0 {
                    return;
                }
                let local = Vec2::new(
                    f32::from(ev.position.x - b.origin.x),
                    f32::from(ev.position.y - b.origin.y),
                );
                let agent_keys: Vec<String> =
                    this.snapshot.agents.iter().map(|a| a.key.clone()).collect();
                let provider_keys: Vec<String> = this
                    .snapshot
                    .providers
                    .iter()
                    .map(|pr| pr.key.clone())
                    .collect();
                let layout = FlowLayout::compute(w, h, &agent_keys, &provider_keys);
                let next = layout.hit_test(local);
                if this.hovered != next {
                    this.hovered = next;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
                if !*is_hovered && this.hovered.is_some() {
                    this.hovered = None;
                    cx.notify();
                }
            }))
            .child(vector_canvas)
            .child(self.render_top_left_hud(cx))
            .child(self.render_top_right_badge(active_motion, now_secs, cx))
            .when(!hide_ticker_narrow, |d| {
                d.child(self.render_bottom_left_ticker(cx))
            })
    }
}

impl ShellView {
    /// Mount and synchronize the real-time `Agent <-> ZenPie <-> Model` flow visualization
    /// for `PageId::Requests`.
    #[inline(never)]
    pub(in crate::ui) fn live_flow_canvas(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *self.palette();
        let reduce_motion = self.reduce_motion();
        let (_, gw_status) = self.gateway_endpoint_and_status();
        let gw_online = !matches!(gw_status, crate::pages::Status::Error);
        let shell_weak = cx.entity().downgrade();

        let view = {
            let mut slot = self.flow_canvas_view.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.clone()
            } else {
                let created =
                    cx.new(|_| FlowCanvasView::new(shell_weak, p, reduce_motion, live, gw_online));
                *slot = Some(created.clone());
                created
            }
        };

        view.update(cx, |v, cx| {
            if v.sync(p, reduce_motion, live, gw_online) {
                cx.notify();
            }
        });

        view.into_any_element()
    }
}
