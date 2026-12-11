//! `OrreryHeroView` 的 GPUI `Render` 实现、单画布图层编排与指针命中测试。

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    BoxShadow, ClickEvent, Context, HitboxBehavior, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, PathBuilder,
    Render, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window,
    canvas, div, point, px,
};

use crate::orrery::{CameraPose, HitRegion, HitTarget, NodeStatus, OrreryPalette, Vec2};
use crate::theme::{zp_fonts, zp_mode, zp_tokens};
use crate::tokens::ThemeMode;

use super::backdrop::{paint_breathing_veil, paint_prebaked_backdrop, paint_ripple_dot_overlay};
use super::format::{
    VERNIER_TICK_COUNT, format_tps_readout, has_tps_reading, pose_chevron_angle_rad,
    rotated_chevron_points,
};
use super::hud::paint_tps_gauge;
use super::paint_nodes::{paint_agents, paint_pools, paint_tools};
use super::paint_rings::{paint_alignments, paint_conduits, paint_rings_half, paint_west_meridian};
use super::paint_routes::{paint_core_point_cloud, paint_routes};
use super::{CallRowHitRegion, GaugeSnapshot, OrreryHeroView, OrreryPrepaint, PaintCtx};

impl Render for OrreryHeroView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 首次渲染时订阅窗口激活/失焦事件，确保失焦立刻 0 FPS 休眠、回焦瞬间无缝唤醒
        if self.activation_subscription.is_none() {
            self.activation_subscription =
                Some(cx.observe_window_activation(window, |this, window, cx| {
                    let active = window.is_window_active();
                    if this.window_active != active {
                        this.window_active = active;
                        this.last_frame_instant = None;
                        this.cruise_skip_next = false;
                        if active && this.should_animate() {
                            cx.notify();
                        }
                    }
                }));
        }
        self.window_active = window.is_window_active();

        let effective_rm = self
            .reduced_motion_override
            .unwrap_or_else(|| cx.reduce_motion());
        self.apply_effective_reduced_motion(effective_rm);
        self.advance_wall_clock();

        if self.window_active && self.should_animate() {
            self.schedule_vsync_frame(window, cx);
        } else {
            self.cruise_skip_next = false;
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let hero_h = self.simulation.hero_height() as f32;
        let pose = self.simulation.pose();
        let entity = cx.entity();
        let shared_prepaint = self.shared.clone();
        let shared_paint = self.shared.clone();

        let orrery_canvas = canvas(
            move |bounds, window, cx| {
                let width = f64::from(bounds.size.width).max(320.0);
                let scale_factor = f64::from(window.scale_factor()).max(1.0);
                let mode = zp_mode(cx);
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

                let (frame, ripples, orbit_time_secs, reduced_motion) = {
                    let view = entity.read(cx);
                    let orbit_time_secs = view.simulation.orbit_time_secs();
                    let reduced_motion = view.simulation.reduced_motion();
                    let frame = view.simulation.project_frame(width, scale_factor);
                    let ripples = view.simulation.ripples().to_vec();
                    let mut state = shared_prepaint.borrow_mut();
                    state.last_bounds = bounds;
                    state.last_viewport_width = width;
                    state.last_hit_regions.clone_from(&frame.hit_regions);
                    state.dot_grid.ensure_synced(
                        width,
                        frame.morph_m,
                        orbit_time_secs,
                        mode.is_dark(),
                        scale_factor,
                    );
                    (frame, ripples, orbit_time_secs, reduced_motion)
                };

                OrreryPrepaint {
                    hitbox,
                    frame,
                    ripples,
                    scale_factor,
                    orbit_time_secs,
                    reduced_motion,
                }
            },
            {
                let entity = cx.entity();
                let weak_for_move = cx.weak_entity();
                let weak_for_click = cx.weak_entity();
                move |bounds, prepaint: OrreryPrepaint, window, cx| {
                    let tokens = zp_tokens(cx);
                    let fonts = zp_fonts(cx);
                    let mode = zp_mode(cx);
                    let palette = match mode {
                        ThemeMode::Light => OrreryPalette::light(),
                        ThemeMode::Dark => OrreryPalette::dark(),
                    };

                    let gauge = {
                        let view = entity.read(cx);
                        let effective_max = view
                            .tps_scale_max
                            .max(view.tps_spring.target() * 1.15)
                            .max(1.0);
                        let has_reading = has_tps_reading(&view.tps_spring);
                        let tip_is_live = has_reading
                            && (view.tps_spring.target() > 0.0
                                || !view.tps_spring.is_settled()
                                || view.simulation.active_route_count() > 0);
                        let is_degraded = prepaint
                            .frame
                            .pools
                            .iter()
                            .any(|p| matches!(p.status, NodeStatus::Warn | NodeStatus::Err));
                        let derived_keys = if prepaint.frame.pools.is_empty() {
                            None
                        } else {
                            let avail: usize =
                                prepaint.frame.pools.iter().map(|p| p.available_keys).sum();
                            let total: usize =
                                prepaint.frame.pools.iter().map(|p| p.total_keys).sum();
                            (total > 0).then_some((avail, total))
                        };
                        let ttft_ms = view.effective_ttft_ms();
                        GaugeSnapshot {
                            formatted_tps: format_tps_readout(&view.tps_spring),
                            vernier_ratio: has_reading.then(|| {
                                view.tps_spring.normalized_ratio(0.0, effective_max, false)
                            }),
                            tip_is_live,
                            is_degraded,
                            ttft_ms,
                            key_counts: view.key_counts.or(derived_keys),
                            morph_m: prepaint.frame.morph_m,
                            labels_opacity: prepaint.frame.labels_opacity,
                            recent_calls: view.recent_calls.clone(),
                            hovered_target: view.hovered_target.clone(),
                            hovered_call_id: view.hovered_call_id.clone(),
                        }
                    };

                    let ctx = PaintCtx {
                        bounds,
                        frame: &prepaint.frame,
                        scale_factor: prepaint.scale_factor,
                        orbit_time_secs: prepaint.orbit_time_secs,
                        reduced_motion: prepaint.reduced_motion,
                        mode,
                        palette: &palette,
                        tokens: &tokens,
                        fonts: &fonts,
                    };

                    let mut state_guard = shared_paint.borrow_mut();
                    let state = &mut *state_guard;

                    // 1. 预烘焙 2× Retina 离屏底图（逐像素平滑椭圆视场 + ~5000 引力透镜点阵 + 176px/132px 零切缝半色调底板）：
                    //    稳态每帧仅 1 次 `window.paint_image`（< 0.05ms GPU），0 `paint_quad`、0 `paint_path`！
                    paint_prebaked_backdrop(&ctx, &mut state.backdrop, &state.dot_grid, window);

                    // 1b. 32 帧预烘焙 `96×24` 宇宙呼吸光罩（288 KB VRAM，0.000ms CPU/帧，0 点阵 quad，0 稳态重建）：
                    //     仅展开态（morph_m <= 0.5）且非 reduced_motion 下绘制，彻底避开操作态左侧实面底板。
                    if !prepaint.reduced_motion && prepaint.frame.morph_m <= 0.5 {
                        paint_breathing_veil(&ctx, &mut state.breathing_veil, window);
                    }

                    // 2. 活跃涟漪与在途星点邻近尾迹局部包围盒叠加层（无涟漪与路由时直接返回，发射 0 个点阵 quad！）
                    let dot_quads = paint_ripple_dot_overlay(
                        &ctx,
                        &state.dot_grid,
                        &mut state.ripple_visits,
                        &prepaint.ripples,
                        window,
                    );
                    state.last_frame_dot_quads = dot_quads;
                    let mut dynamic_quads = dot_quads;

                    // 3. 三环后半段（depth < 0：三维倾角合批弧 + 6 桶合批刻度 + 精简粒子带）
                    dynamic_quads += paint_rings_half(&ctx, false, window);

                    // 4. 西侧子午弧（锚定本机 Agent）
                    paint_west_meridian(&ctx, window);

                    // 5. 水平入口与出口导管曲线（悬停/选中 Agent → Core → 连接密钥池脊梁线醒目）
                    paint_conduits(&ctx, gauge.hovered_target.as_ref(), window);

                    // 6. ZenPie 4-Path 折面点云核心（2 暗面 + 2 实面 + 对角高光带 + :3625 端口读数）
                    dynamic_quads +=
                        paint_core_point_cloud(&ctx, &mut state.text_cache, window, cx);

                    // 7. 三环前半段（depth >= 0）与合批纪元对齐线
                    dynamic_quads += paint_rings_half(&ctx, true, window);
                    paint_alignments(&ctx, window);

                    // 8. 外环工具星点与渐细衍射星芒（II / III 环黄金角 + 克制微星闪烁 + 字形轮廓标签防碰撞）
                    paint_tools(
                        &ctx,
                        gauge.hovered_target.as_ref(),
                        &gauge.recent_calls,
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 9. I 环模型密钥池（无描边 3D 相位宝石球体 + 前后深度排序 1.5px 卫星 + 字形轮廓标签）
                    paint_pools(
                        &ctx,
                        gauge.hovered_target.as_ref(),
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 10. 西侧子午弧 Agent 方形像素与字形轮廓标签
                    paint_agents(
                        &ctx,
                        gauge.hovered_target.as_ref(),
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 11. 在途连续请求路由（虚线转移螺线 + 12 档纤细彗尾 + 微星闪烁十字核，零径向光斑）
                    paint_routes(&ctx, window);

                    // 12. 左侧仪表区（Geist Pixel Square TPS + tok/s + 24 格居中游标 + 首字延迟/可用密钥 KPI + 4 列调用日志）
                    paint_tps_gauge(
                        &ctx,
                        &gauge,
                        &mut state.text_cache,
                        &mut state.last_call_hit_regions,
                        window,
                        cx,
                    );
                    dynamic_quads += prepaint.frame.tools.len()
                        + prepaint
                            .frame
                            .pools
                            .iter()
                            .map(|p| p.satellites.len())
                            .sum::<usize>()
                        + prepaint.frame.agents.len()
                        + VERNIER_TICK_COUNT;
                    state.last_frame_dynamic_quads = dynamic_quads;
                    drop(state_guard);

                    // 13. 节流指针悬停与点击分发（仅在命中目标变化时通知视图重绘，空白移动零重绘）
                    let hitbox_move = prepaint.hitbox.clone();
                    let shared_move = shared_paint.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if !phase.bubble() {
                            return;
                        }
                        let mut state = shared_move.borrow_mut();
                        let (hit, call_hit) = if hitbox_move.is_hovered(window) {
                            let local = Vec2::new(
                                f64::from(event.position.x - state.last_bounds.origin.x),
                                f64::from(event.position.y - state.last_bounds.origin.y),
                            );
                            let call_hit = hit_test_call_rows(&state.last_call_hit_regions, local);
                            let target_hit = if call_hit.is_some() {
                                None
                            } else {
                                hit_test_regions(&state.last_hit_regions, local)
                            };
                            (target_hit, call_hit)
                        } else {
                            (None, None)
                        };
                        let target_changed = state.last_hovered_target != hit;
                        let call_changed = state.last_hovered_call_id != call_hit;
                        if !target_changed && !call_changed {
                            return;
                        }
                        if target_changed {
                            state.last_hovered_target = hit.clone();
                        }
                        if call_changed {
                            state.last_hovered_call_id = call_hit.clone();
                        }
                        drop(state);
                        let _ = weak_for_move.update(cx, |this, cx| {
                            if target_changed {
                                this.set_hovered_target(hit, window, cx);
                            }
                            if call_changed {
                                this.set_hovered_call_id(call_hit, cx);
                            }
                        });
                    });

                    let hitbox_click = prepaint.hitbox;
                    let shared_click = shared_paint;
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if !phase.bubble()
                            || event.button != MouseButton::Left
                            || !hitbox_click.is_hovered(window)
                        {
                            return;
                        }
                        let (call_hit, target_hit) = {
                            let state = shared_click.borrow();
                            let local = Vec2::new(
                                f64::from(event.position.x - state.last_bounds.origin.x),
                                f64::from(event.position.y - state.last_bounds.origin.y),
                            );
                            let call_hit = hit_test_call_rows(&state.last_call_hit_regions, local);
                            let target_hit = if call_hit.is_some() {
                                None
                            } else {
                                hit_test_regions(&state.last_hit_regions, local)
                            };
                            (call_hit, target_hit)
                        };
                        if let Some(request_id) = call_hit {
                            let _ = weak_for_click.update(cx, |this, cx| {
                                this.handle_call_record_click(request_id, window, cx);
                            });
                            cx.stop_propagation();
                        } else if let Some(target) = target_hit {
                            let _ = weak_for_click.update(cx, |this, cx| {
                                this.handle_hit_click(target, window, cx);
                            });
                            cx.stop_propagation();
                        }
                    });
                }
            },
        )
        .size_full();

        let morph_m = self.simulation.morph_m();
        let toggle_tip = match pose {
            CameraPose::Expanded => "收起天体仪",
            CameraPose::Operational => "展开天体仪",
        };
        let chevron_canvas = canvas(
            |_bounds, _window, _cx| {},
            move |bounds, (), window, _cx| {
                let center = Vec2::new(
                    f64::from(bounds.origin.x) + f64::from(bounds.size.width) * 0.5,
                    f64::from(bounds.origin.y) + f64::from(bounds.size.height) * 0.5,
                );
                let angle = pose_chevron_angle_rad(morph_m);
                let [p0, p1, p2] = rotated_chevron_points(center, angle);
                let mut builder = PathBuilder::stroke(px(1.5));
                builder.move_to(point(px(p0.x as f32), px(p0.y as f32)));
                builder.line_to(point(px(p1.x as f32), px(p1.y as f32)));
                builder.line_to(point(px(p2.x as f32), px(p2.y as f32)));
                if let Ok(path) = builder.build() {
                    let color = window.text_style().color;
                    window.paint_path(path, color);
                }
            },
        )
        .size(px(14.0));
        let toggle_focus = window
            .use_keyed_state("orrery-pose-toggle-focus", cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        div()
            .id("orrery-hero")
            .test_support()
            .relative()
            .w_full()
            .h(px(hero_h))
            .flex_shrink_0()
            .overflow_hidden()
            .border_b_1()
            .border_color(if pose == CameraPose::Expanded {
                c.line_strong
            } else {
                c.line
            })
            .child(orrery_canvas)
            // 姿态切换按钮：按 DESIGN.md:440 对齐 4px 网格，严格 28×28px，锚定于右下角（right = 12px, bottom = 12px）
            .child(
                div()
                    .id("orrery-pose-toggle-slot")
                    .test_support()
                    .absolute()
                    .right(px(12.0))
                    .bottom(px(12.0))
                    .occlude()
                    .child(
                        div()
                            .id("orrery-pose-toggle")
                            .test_support()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.0))
                            .rounded(tokens.radius.md)
                            .text_color(c.ink_3)
                            .track_focus(&toggle_focus)
                            .focus_visible(move |s| {
                                s.shadow(vec![
                                    BoxShadow::new(px(0.0), px(0.0), c.ink)
                                        .blur_radius(px(0.0))
                                        .spread_radius(focus_stroke_width)
                                        .inset(),
                                ])
                            })
                            .hover(move |s| s.bg(c.hover).text_color(c.ink))
                            .active(move |s| s.bg(c.pressed).text_color(c.ink))
                            .tooltip(move |window, cx| {
                                Tooltip::new(SharedString::from(toggle_tip)).build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default();
                            })
                            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                                if !matches!(ev, ClickEvent::Keyboard(_)) {
                                    this.toggle_pose(window, cx);
                                }
                            }))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                if !ev.is_held
                                    && !ev.keystroke.modifiers.modified()
                                    && matches!(ev.keystroke.key.as_str(), "enter" | "space" | " ")
                                {
                                    this.toggle_pose(window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(chevron_canvas),
                    ),
            )
    }
}

fn hit_test_call_rows(regions: &[CallRowHitRegion], pt: Vec2) -> Option<String> {
    regions
        .iter()
        .find(|r| pt.x >= r.x0 && pt.x <= r.x1 && pt.y >= r.y0 && pt.y <= r.y1)
        .map(|r| r.request_id.clone())
}

fn hit_test_regions(regions: &[HitRegion], pt: Vec2) -> Option<HitTarget> {
    let mut best_non_core: Option<(f64, &HitTarget)> = None;
    let mut best_core: Option<(f64, &HitTarget)> = None;
    for region in regions {
        let d = region.center.distance(pt);
        if d <= region.radius_px {
            let slot = if matches!(region.target, HitTarget::Core) {
                &mut best_core
            } else {
                &mut best_non_core
            };
            match slot {
                None => *slot = Some((d, &region.target)),
                Some((best_d, _)) if d < *best_d => *slot = Some((d, &region.target)),
                _ => {}
            }
        }
    }
    best_non_core
        .or(best_core)
        .map(|(_, target)| target.clone())
}
