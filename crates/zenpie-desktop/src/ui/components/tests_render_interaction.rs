use gpui_kit::component::v_flex;
use gpui_kit::{
    AppContext as _, Context, ElementId, IntoElement, ParentElement as _, Render, SharedString,
    Styled, Window, div, px,
};

use super::*;
use crate::theme::apply_theme;
use crate::tokens::ThemeMode;

struct ComponentsHarness {
    active_seg: SharedString,
    drawer_key: SharedString,
    drawer_closing: bool,
    toast_closing: bool,
    checked: bool,
}

impl Render for ComponentsHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let segs = vec![
            SegmentItem::new("low", "低"),
            SegmentItem::new("mid", "中"),
            SegmentItem::new("high", "高"),
        ];
        let interactive_chips = vec![
            AgentChip::new("cc", "CC", "Claude Code", AgentChipState::Assigned)
                .icon_path("icons/claude-code.svg"),
            AgentChip::new("oc", "OC", "OpenCode", AgentChipState::Unassigned),
            AgentChip::new("cx", "CX", "Codex", AgentChipState::PendingWrite),
            AgentChip::new("pi", "PI", "Pi", AgentChipState::PendingRemove),
            AgentChip::new(
                "zd",
                "ZD",
                "Zed",
                AgentChipState::Unsupported(SharedString::from("Zed 没有 Skills 机制")),
            ),
        ];
        let readonly_chips = vec![AgentChip::new(
            "cc",
            "CC",
            "Claude Code",
            AgentChipState::Assigned,
        )];

        v_flex()
            .relative()
            .size_full()
            .child(
                PageHead::new("13")
                    .readout_denominator("/ 16")
                    .readout_unit("可用密钥")
                    .readout_tone(StatusTone::Warn)
                    .kv(PageHeadKv::new("首字延迟", "51ms"))
                    .control(
                        ZpButton::new("h-danger")
                            .danger()
                            .fixed_width(px(116.0))
                            .label("移除供应商"),
                    ),
            )
            .child(
                SegmentedUnderline::new("h-seg", segs, self.active_seg.clone()).on_select(
                    cx.listener(|this, id: &SharedString, _, cx| {
                        this.active_seg = id.clone();
                        cx.notify();
                    }),
                ),
            )
            .child(
                ListRow::new("h-row-1", "Anthropic")
                    .leading_icon_path("icons/anthropic.svg")
                    .subtitle("api.anthropic.com")
                    .selected(false)
                    .middle(AgentStrip::new("h-ro-strip", readonly_chips))
                    .trailing(VernierScaleView::new("h-vernier", 0.41).readout("41%")),
            )
            .child(
                ListRow::new("h-row-2", "ZenMux")
                    .subtitle_sans("备用密钥池")
                    .selected(true)
                    .middle(
                        AgentStrip::new("h-rw-strip", interactive_chips).on_toggle(|_, _, _| {}),
                    ),
            )
            .child(
                CheckboxGridCell::new("h-cell-1", "context7", self.checked)
                    .icon_path("icons/context7.svg")
                    .load_mode("常驻")
                    .trailing_meta("14ms")
                    .pending_sync(true)
                    .on_toggle(cx.listener(|this, _, _, cx| {
                        this.checked = !this.checked;
                        cx.notify();
                    })),
            )
            .child(
                CheckboxGridCell::new("h-cell-2", "rust-rules", false)
                    .unsupported_reason("Zed 没有 Skills 机制"),
            )
            .child(ZpCheckbox::new("h-cb", self.checked).on_toggle(|_, _, _| {}))
            .child(
                div().absolute().top_0().right_0().bottom_0().child(
                    DetailDrawer::new("h-drawer", "ZenMux")
                        .icon_path("icons/zenmux.svg")
                        .subtitle("https://zenmux.ai/api/v1/chat/completions")
                        .content_key(self.drawer_key.clone())
                        .closing(self.drawer_closing)
                        .child(div().w_full().child("section"))
                        .footer(div().child("footer")),
                ),
            )
            .child(
                Toast::new("h-toast", "已同步配置")
                    .tone(StatusTone::Neutral)
                    .closing(self.toast_closing),
            )
    }
}

#[gpui_kit::test]
fn upgraded_components_render_across_themes_transitions_and_reduced_motion(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(false);
    });

    let (view, vcx) = cx.add_window_view(|_, _| ComponentsHarness {
        active_seg: SharedString::from("low"),
        drawer_key: SharedString::from("item-a"),
        drawer_closing: false,
        toast_closing: false,
        checked: true,
    });

    // Frame 1 (Light, motion on)
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Switch segment + drawer content_key + Dark theme (verifies transition retargeting & 160ms swap)
    vcx.update(|window, cx| {
        apply_theme(ThemeMode::Dark, cx);
        view.update(cx, |this, cx| {
            this.active_seg = SharedString::from("high");
            this.drawer_key = SharedString::from("item-b");
            this.checked = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Trigger closing animations + reduced_motion (snaps cleanly without panic)
    vcx.update(|window, cx| {
        cx.set_reduce_motion(true);
        view.update(cx, |this, cx| {
            this.drawer_closing = true;
            this.toast_closing = true;
            this.active_seg = SharedString::from("mid");
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
}

#[gpui_kit::test]
async fn keyboard_focus_and_click_activate_upgraded_primitives(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(true);
    });

    struct InteractiveHarness {
        active_seg: SharedString,
        cell_checked: bool,
        cb_checked: bool,
        last_agent: Option<SharedString>,
        btn_clicks: usize,
    }

    impl Render for InteractiveHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let segs = vec![
                SegmentItem::new("low", "低"),
                SegmentItem::new("high", "高"),
            ];
            let chips = vec![
                AgentChip::new("cc", "CC", "Claude Code", AgentChipState::Assigned),
                AgentChip::new(
                    "zd",
                    "ZD",
                    "Zed",
                    AgentChipState::Unsupported(SharedString::from("不支持")),
                ),
            ];

            v_flex()
                .size_full()
                .child(
                    ZpButton::new("k-btn")
                        .fixed_width(px(110.0))
                        .label("测活")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.btn_clicks += 1;
                            cx.notify();
                        })),
                )
                .child(
                    SegmentedUnderline::new("k-seg", segs, self.active_seg.clone()).on_select(
                        cx.listener(|this, id: &SharedString, _, cx| {
                            this.active_seg = id.clone();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    CheckboxGridCell::new("k-cell", "context7", self.cell_checked).on_toggle(
                        cx.listener(|this, _, _, cx| {
                            this.cell_checked = !this.cell_checked;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    ZpCheckbox::new("k-cb", self.cb_checked).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.cb_checked = !this.cb_checked;
                            cx.notify();
                        },
                    )),
                )
                .child(AgentStrip::new("k-strip", chips).on_toggle(cx.listener(
                    |this, id: &SharedString, _, cx| {
                        this.last_agent = Some(id.clone());
                        cx.notify();
                    },
                )))
        }
    }

    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        Default::default(),
                        gpui_kit::size(px(800.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| InteractiveHarness {
                        active_seg: SharedString::from("low"),
                        cell_checked: false,
                        cb_checked: false,
                        last_agent: None,
                        btn_clicks: 0,
                    })
                },
            )
        })
        .await
        .expect("open interactive harness window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Tab 序列依次经过：k-btn -> k-seg(low) -> k-seg(high) -> k-cell -> k-cb -> k-strip(cc)
        window.press("tab", cx);
        window.press("enter", cx);
        assert_eq!(view.read(cx).btn_clicks, 1);

        window.press("tab", cx); // k-seg(low)
        window.press("tab", cx); // k-seg(high)
        window.press("space", cx);
        assert_eq!(view.read(cx).active_seg.as_ref(), "high");
        window.press("left", cx);
        assert_eq!(view.read(cx).active_seg.as_ref(), "low");
        window.press("right", cx);
        assert_eq!(view.read(cx).active_seg.as_ref(), "high");

        window.press("tab", cx); // k-cell
        window.press("space", cx);
        assert!(view.read(cx).cell_checked);

        window.press("tab", cx); // k-cb
        window.press("enter", cx);
        assert!(view.read(cx).cb_checked);

        window.press("tab", cx); // k-strip(cc); unsupported zd 不参与 tab 焦点
        window.press("space", cx);
        assert_eq!(view.read(cx).last_agent.as_deref(), Some("cc"));
    })
    .expect("update interactive harness window");
}

#[gpui_kit::test]
fn segmented_underline_aligns_flush_and_status_dot_causes_zero_shift(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(true);
    });

    struct SegHarness {
        show_dot: bool,
    }

    impl Render for SegHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mut second = SegmentItem::new("skills", "Skills").count(4);
            if self.show_dot {
                second = second.status_dot(StatusTone::Warn);
            }
            let items = vec![
                SegmentItem::new("all", "全部").count(12),
                second,
                SegmentItem::new("cli", "CLI").count(2),
            ];
            div()
                .w(px(600.0))
                .pl(px(24.0))
                .child(SegmentedUnderline::new("seg-align", items, "all"))
        }
    }

    let (view, vcx) = cx.add_window_view(|_, _| SegHarness { show_dot: false });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let tab_bounds = |vcx: &mut gpui_kit::VisualTestContext, tab_id: &'static str| {
        use gpui_kit::test::TestWindowExt as _;
        vcx.update(|window, _| {
            window
                .find((ElementId::from("seg-align"), SharedString::from(tab_id)))
                .bounds()
        })
    };

    let tab_all_before = tab_bounds(vcx, "all");
    let tab_skills_before = tab_bounds(vcx, "skills");
    let tab_cli_before = tab_bounds(vcx, "cli");

    assert_eq!(
        tab_all_before.origin.x,
        px(24.0),
        "首项必须与 24px 页边距齐平，不得再偏右 4px"
    );

    vcx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.show_dot = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let tab_skills_after = tab_bounds(vcx, "skills");
    let tab_cli_after = tab_bounds(vcx, "cli");

    assert_eq!(
        tab_skills_before.size.width, tab_skills_after.size.width,
        "显示状态圆点不得改变当前页签宽度"
    );
    assert_eq!(
        tab_cli_before.origin.x, tab_cli_after.origin.x,
        "显示状态圆点不得挤动右侧兄弟页签"
    );
}

#[gpui_kit::test]
fn checkbox_grid_cell_pending_dot_causes_zero_shift_and_paints_warn_square(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        cx.set_reduce_motion(true);
    });

    struct CellHarness {
        pending: bool,
    }

    impl Render for CellHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(360.0)).child(
                CheckboxGridCell::new("cell-pos", "context7", true)
                    .trailing_meta("14ms")
                    .pending_sync(self.pending),
            )
        }
    }

    let (view, vcx) = cx.add_window_view(|_, _| CellHarness { pending: false });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let warn_bg: gpui_kit::Background = crate::tokens::DesignTokens::for_mode(ThemeMode::Light)
        .colors
        .warn
        .into();
    let count_warn_4px_dots = |vcx: &mut gpui_kit::VisualTestContext| {
        vcx.update(|window, _| {
            let expected = px(4.0).scale(window.scale_factor());
            window
                .painted_quads()
                .iter()
                .filter(|q| {
                    q.background == warn_bg
                        && q.bounds.size.width == expected
                        && q.bounds.size.height == expected
                })
                .count()
        })
    };

    let meta_bounds = |vcx: &mut gpui_kit::VisualTestContext| {
        use gpui_kit::test::TestWindowExt as _;
        vcx.update(|window, _| {
            window
                .find((ElementId::from("cell-pos"), "trailing-meta"))
                .bounds()
        })
    };

    assert_eq!(count_warn_4px_dots(vcx), 0);
    let meta_before = meta_bounds(vcx);
    assert_eq!(
        meta_before.size.width,
        px(46.0),
        "trailing_meta 应至少为 46px 槽位以容纳 100.0s"
    );

    vcx.update(|window, cx| {
        view.update(cx, |this, cx| {
            this.pending = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    let meta_after = meta_bounds(vcx);
    assert_eq!(
        count_warn_4px_dots(vcx),
        1,
        "pending_sync 应绘制 1 个右上角 4×4px warn 方点"
    );
    assert_eq!(
        meta_before, meta_after,
        "开启 pending_sync 不得移动或挤压 trailing_meta 槽位"
    );
}
