use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::TooltipDefaults;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled, Window, div, point, px,
};

use super::*;
use crate::theme::{apply_theme, zp_tokens};
use crate::tokens::ThemeMode;

#[gpui_kit::test]
fn list_row_stops_click_propagation_by_default_and_allows_opt_out(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(true);
    });

    struct RowBubbleHarness {
        stop_prop: bool,
        row_clicks: Rc<Cell<usize>>,
        parent_clicks: Rc<Cell<usize>>,
    }

    impl Render for RowBubbleHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let row_clicks = self.row_clicks.clone();
            let parent_clicks = self.parent_clicks.clone();
            div()
                .id("row-parent-zone")
                .w(px(400.0))
                .h(px(120.0))
                .on_click(move |_, _, _| {
                    parent_clicks.set(parent_clicks.get() + 1);
                })
                .child(
                    ListRow::new("row-bubble-test", "Anthropic")
                        .stop_propagation(self.stop_prop)
                        .on_click(move |_, _, _| {
                            row_clicks.set(row_clicks.get() + 1);
                        }),
                )
        }
    }

    let row_clicks = Rc::new(Cell::new(0));
    let parent_clicks = Rc::new(Cell::new(0));
    let (view, vcx) = cx.add_window_view({
        let row_clicks = row_clicks.clone();
        let parent_clicks = parent_clicks.clone();
        move |_, _| RowBubbleHarness {
            stop_prop: true,
            row_clicks,
            parent_clicks,
        }
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 默认 stop_propagation(true)：点击 ListRow 不得冒泡到父级空白关闭处理器
    vcx.simulate_click(point(px(80.0), px(24.0)), gpui_kit::Modifiers::default());
    assert_eq!(row_clicks.get(), 1);
    assert_eq!(parent_clicks.get(), 0);

    // 显式 stop_propagation(false) 时允许冒泡
    vcx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.stop_prop = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_click(point(px(80.0), px(24.0)), gpui_kit::Modifiers::default());
    assert_eq!(row_clicks.get(), 2);
    assert_eq!(parent_clicks.get(), 1);
}

#[gpui_kit::test]
fn vernier_canvas_renders_single_node_and_zero_lit_ticks_when_inactive(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(true);
    });

    struct VernierHarness {
        value: Option<f32>,
    }

    impl Render for VernierHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(240.0)).h(px(40.0)).child(
                VernierScaleView::optional("v-canvas", self.value)
                    .tone(VernierTone::Live)
                    .readout("44 TPS"),
            )
        }
    }

    let light = crate::tokens::DesignTokens::for_mode(ThemeMode::Light).colors;
    let live_bg: gpui_kit::Background = light.live.into();
    let lit_bg: gpui_kit::Background = light.ink_2.into();
    let unlit_bg: gpui_kit::Background = light.line_strong.opacity(0.55).into();

    // 活跃态（0.5 -> tip = 10，10 格点亮 + 1 格 live 尖端 + 9 格未点亮）
    let (view, vcx) = cx.add_window_view(|_, _| VernierHarness { value: Some(0.5) });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let (tips, lits, unlits) = vcx.update(|window, _| {
        let quads = window.painted_quads();
        let tips = quads.iter().filter(|q| q.background == live_bg).count();
        let lits = quads.iter().filter(|q| q.background == lit_bg).count();
        let unlits = quads.iter().filter(|q| q.background == unlit_bg).count();
        (tips, lits, unlits)
    });
    assert_eq!(tips, 1, "活跃游标应绘制 1 根尖端指针");
    assert_eq!(lits, 10, "value=0.5 对应 10 格已点亮刻度");
    assert_eq!(unlits, 9, "其余 9 格保持未点亮弱化态");

    // 非活跃态（None -> 0 格点亮，全部 20 格未点亮）
    vcx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.value = None;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let (tips_idle, lits_idle, unlits_idle) = vcx.update(|window, _| {
        let quads = window.painted_quads();
        let tips = quads.iter().filter(|q| q.background == live_bg).count();
        let lits = quads.iter().filter(|q| q.background == lit_bg).count();
        let unlits = quads.iter().filter(|q| q.background == unlit_bg).count();
        (tips, lits, unlits)
    });
    assert_eq!(tips_idle, 0, "非活跃态不得点亮尖端");
    assert_eq!(lits_idle, 0, "非活跃态不得点亮任何刻度");
    assert_eq!(unlits_idle, 20, "非活跃态应绘制全部 20 格未点亮刻度");
}

#[gpui_kit::test]
fn overflow_tooltip_text_detects_truncation_without_false_positives(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(true);
        TooltipDefaults::new()
            .with_show_delay(Duration::from_millis(50))
            .install(cx);
    });

    struct OverflowHarness;

    impl Render for OverflowHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tokens = zp_tokens(cx);
            let c = tokens.colors;
            v_flex()
                .w(px(120.0))
                .child(
                    div()
                        .w_full()
                        .h(px(24.0))
                        .child(render_overflow_tooltip_text(
                            "ov-short",
                            "OK",
                            tokens.typography.name,
                            c.ink,
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(24.0))
                        .child(render_overflow_tooltip_text(
                            "ov-long",
                            "enterprise-gateway-eu-central-1/anthropic.claude-opus-4-6-20260901",
                            tokens.typography.name,
                            c.ink,
                        )),
                )
                .child(
                    div().w_full().h(px(24.0)).child(
                        OverflowTooltipText::new("ov-preshortened", "sonnet-4-6")
                            .full_text("anthropic/claude-sonnet-4-6-20250929")
                            .role(tokens.typography.mono)
                            .color(c.ink),
                    ),
                )
        }
    }

    let (_view, vcx) = cx.add_window_view(|_, _| OverflowHarness);
    // 第 1 帧 prepaint 完成实际宽度量测，第 2 帧按量测结果决定是否挂载 Tooltip
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let tooltip_quad_count = |vcx: &mut gpui_kit::VisualTestContext| {
        let slab_bg: gpui_kit::Background = crate::tokens::DesignTokens::for_mode(ThemeMode::Light)
            .colors
            .slab
            .into();
        vcx.update(|window, _| {
            window
                .painted_quads()
                .iter()
                .filter(|q| q.background == slab_bg)
                .count()
        })
    };

    // 1. 悬停完整放得下的短文本 `OK`：不得弹出 Tooltip
    vcx.simulate_mouse_move(
        point(px(20.0), px(12.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    vcx.executor().advance_clock(Duration::from_secs(1));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        tooltip_quad_count(vcx),
        0,
        "未截断的短文本不得弹出冗余 Tooltip"
    );

    // 2. 悬停被截断的超长文本：必须弹出 Tooltip
    vcx.simulate_mouse_move(
        point(px(20.0), px(36.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    vcx.executor().advance_clock(Duration::from_secs(1));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        tooltip_quad_count(vcx) > 0,
        "真正被截断的超长文本悬停时必须弹出 Tooltip"
    );

    // 3. 移出清场后，悬停已预精简文本（full_text != text）：必须弹出完整原文 Tooltip
    vcx.simulate_mouse_move(
        point(px(300.0), px(300.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    vcx.executor().advance_clock(Duration::from_secs(1));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.simulate_mouse_move(
        point(px(20.0), px(60.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    vcx.executor().advance_clock(Duration::from_secs(1));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        tooltip_quad_count(vcx) > 0,
        "已通过智能去噪精简的文本悬停时必须弹出完整原文 Tooltip"
    );
}

#[gpui_kit::test]
fn detail_drawer_header_is_56px_and_scroll_edge_fade_is_click_through(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(true);
    });

    struct DrawerAndFadeHarness {
        clicks: Rc<Cell<usize>>,
    }

    impl Render for DrawerAndFadeHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let c = zp_tokens(cx).colors;
            let clicks = self.clicks.clone();
            h_flex()
                .items_start()
                .w(px(800.0))
                .h(px(400.0))
                .child(
                    div()
                        .relative()
                        .w(px(200.0))
                        .h(px(40.0))
                        .child(
                            div()
                                .id("under-fade-btn")
                                .size_full()
                                .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
                        )
                        .child(
                            ScrollEdgeFade::horizontal(c.slab)
                                .id("test-edge-fade")
                                .show_start(true)
                                .show_end(true),
                        ),
                )
                .child(
                    DetailDrawer::new("drawer-56", "Anthropic")
                        .content_key("pool-a")
                        .child(div().h(px(40.0)).child("body")),
                )
        }
    }

    let clicks = Rc::new(Cell::new(0));
    let (_view, vcx) = cx.add_window_view({
        let clicks = clicks.clone();
        move |_, _| DrawerAndFadeHarness { clicks }
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let header = vcx.update(|window, _| {
        use gpui_kit::test::TestWindowExt as _;
        window
            .find((ElementId::from("drawer-56"), "header"))
            .bounds()
    });
    assert!(
        header.size.height >= px(56.0),
        "DetailDrawer 标题栏高度必须 >= 56px（4px 网格），实测 {:?}",
        header.size.height
    );

    // 点击被 ScrollEdgeFade 覆盖的左缘与右缘，必须完全穿透到底层按钮
    vcx.simulate_click(point(px(8.0), px(20.0)), gpui_kit::Modifiers::default());
    vcx.simulate_click(point(px(192.0), px(20.0)), gpui_kit::Modifiers::default());
    assert_eq!(clicks.get(), 2, "ScrollEdgeFade 必须完全非交互且点击穿透");
}

#[gpui_kit::test]
fn meter_segments_smooth_hover_lifts_centered_from_12_to_15_with_zero_shift(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(false);
    });

    struct MeterHarness;

    impl Render for MeterHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(200.0)).h(px(40.0)).child(
                MeterSegments::new(
                    "meter-hover-test",
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Standby,
                        KeySegmentState::RateLimited,
                    ],
                )
                .small()
                .summary("2/3"),
            )
        }
    }

    let (_view, vcx) = cx.add_window_view(|_, _| MeterHarness);
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let light = crate::tokens::DesignTokens::for_mode(ThemeMode::Light).colors;
    let rest_active_bg: gpui_kit::Background = light.ink_2.into();
    let hover_active_bg: gpui_kit::Background = light.ink.into();
    let warn_bg: gpui_kit::Background = light.warn.into();

    // 静止态：Active 竖条高 12px 且为 c.ink_2，Warn 竖条高 12px
    let (has_rest_active, has_rest_warn) = vcx.update(|window, _| {
        let scale = window.scale_factor();
        let bar_w = px(4.0).scale(scale);
        let rest_h = px(12.0).scale(scale);
        let quads = window.painted_quads();
        let active = quads.iter().any(|q| {
            q.bounds.size.width == bar_w
                && q.bounds.size.height == rest_h
                && q.background == rest_active_bg
        });
        let warn = quads.iter().any(|q| {
            q.bounds.size.width == bar_w
                && q.bounds.size.height == rest_h
                && q.background == warn_bg
        });
        (active, warn)
    });
    assert!(has_rest_active, "静止态健康竖条应为 4×12px 且着色 c.ink_2");
    assert!(has_rest_warn, "静止态限流竖条应为 4×12px");

    // 悬停到计量竖条并推进 160ms（超过 120ms ease-out 时长）
    vcx.simulate_mouse_move(
        point(px(6.0), px(8.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.executor().advance_clock(Duration::from_millis(160));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 悬停完成态：Active 竖条抬升至 15px 且提亮至 c.ink，Warn 竖条同步抬升至 15px
    let (has_hover_active, has_hover_warn) = vcx.update(|window, _| {
        let scale = window.scale_factor();
        let bar_w = px(4.0).scale(scale);
        let lifted_h = px(15.0).scale(scale);
        let quads = window.painted_quads();
        let active = quads.iter().any(|q| {
            q.bounds.size.width == bar_w
                && q.bounds.size.height == lifted_h
                && q.background == hover_active_bg
        });
        let warn = quads.iter().any(|q| {
            q.bounds.size.width == bar_w
                && q.bounds.size.height == lifted_h
                && q.background == warn_bg
        });
        (active, warn)
    });
    assert!(
        has_hover_active,
        "悬停后健康竖条应在固定 16px 槽位内平滑抬升至 15px 并提亮为 c.ink"
    );
    assert!(has_hover_warn, "悬停后限流竖条应同步平滑抬升至 15px");
}
