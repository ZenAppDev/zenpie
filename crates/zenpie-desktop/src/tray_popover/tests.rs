use std::sync::Arc;

use crate::prefs::DesktopPrefs;
use crate::tokens::{AccentPreset, Palette, ThemePreset, WindowBackdrop};
use crate::tray::{
    OpenButtonPlacement, POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT,
    PopoverAnchorEdge, QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, TrayAgentItem, TrayEvent,
    TraySnapshot, TrayStore, open_button_placement,
};

use super::*;

#[core::prelude::v1::test]
fn strictly_omits_tools_tab_when_both_mcp_and_skills_disabled() {
    let none = visible_tabs(false, false);
    assert_eq!(
        none,
        vec![PopoverTab::Agents, PopoverTab::Usage, PopoverTab::Requests]
    );
    assert_eq!(PopoverTab::Requests.label(), "请求记录");
    assert!(!none.contains(&PopoverTab::Tools));
    assert_eq!(
        normalize_tab(PopoverTab::Tools, false, false),
        PopoverTab::Agents
    );

    let mcp_only = visible_tabs(true, false);
    assert_eq!(mcp_only.len(), 4);
    assert!(mcp_only.contains(&PopoverTab::Tools));
    assert_eq!(
        normalize_tab(PopoverTab::Tools, true, false),
        PopoverTab::Tools
    );

    let skills_only = visible_tabs(false, true);
    assert_eq!(skills_only.len(), 4);
    assert!(skills_only.contains(&PopoverTab::Tools));

    let both = visible_tabs(true, true);
    assert_eq!(both.len(), 4);
}

#[core::prelude::v1::test]
fn edge_aware_open_button_follows_platform_tray_edge() {
    assert_eq!(
        open_button_placement(PopoverAnchorEdge::Top),
        OpenButtonPlacement::Header
    );
    assert_eq!(
        open_button_placement(PopoverAnchorEdge::Bottom),
        OpenButtonPlacement::Footer
    );
}

#[core::prelude::v1::test]
fn fixed_popover_height_is_invariant_across_tabs_and_item_counts() {
    let empty = TraySnapshot::default();
    let demo = TraySnapshot::demo();
    let expected = fixed_popover_height(1.0);
    assert_eq!(expected, POPOVER_FIXED_HEIGHT);

    for tab in [
        PopoverTab::Agents,
        PopoverTab::Usage,
        PopoverTab::Requests,
        PopoverTab::Tools,
    ] {
        assert_eq!(desired_popover_height(&empty, tab), expected);
        assert_eq!(desired_popover_height(&demo, tab), expected);
    }

    // Text scaling grows monotonically without exceeding bounds.
    assert!(fixed_popover_height(1.25) > fixed_popover_height(1.0));
    assert!(fixed_popover_height(0.90) < fixed_popover_height(1.0));
    for scale in [0.80_f32, 0.90, 1.0, 1.15, 1.25, 1.50] {
        let h = fixed_popover_height(scale);
        assert!((POPOVER_MIN_HEIGHT..=POPOVER_MAX_HEIGHT).contains(&h));
    }
}

#[core::prelude::v1::test]
fn paginate_slice_clamps_pages_and_chunks_cleanly() {
    let empty: &[i32] = &[];
    assert_eq!(paginate_slice(empty, 0, 4), (empty, 0, 1));
    assert_eq!(paginate_slice(empty, 9, 4), (empty, 0, 1));

    let items: Vec<i32> = (0..10).collect();
    assert_eq!(paginate_slice(&items, 0, 4), (&[0, 1, 2, 3][..], 0, 3));
    assert_eq!(paginate_slice(&items, 1, 4), (&[4, 5, 6, 7][..], 1, 3));
    assert_eq!(paginate_slice(&items, 2, 4), (&[8, 9][..], 2, 3));
    assert_eq!(paginate_slice(&items, 99, 4), (&[8, 9][..], 2, 3));
}

#[core::prelude::v1::test]
fn popover_backdrop_uses_transparent_on_windows_and_vibrancy_on_macos() {
    let solid_light = Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
    let solid_dark = Palette::for_preset(ThemePreset::GoogleDark, AccentPreset::Indigo);
    let frosted_light = Palette::for_preset(ThemePreset::FrostedLight, AccentPreset::GoogleBlue);
    let frosted_dark = Palette::for_preset(ThemePreset::FrostedObsidian, AccentPreset::Indigo);
    let aurora = Palette::for_preset(ThemePreset::AuroraGlass, AccentPreset::Indigo);
    let mist = Palette::for_preset(ThemePreset::MistGradient, AccentPreset::Teal);

    // Windows always uses per-pixel Transparent to eliminate DWM square/8px corner artifacts
    // across every solid, Mica, MicaAlt, and gradient theme preset.
    for palette in [
        solid_light,
        solid_dark,
        frosted_light,
        frosted_dark,
        aurora,
        mist,
    ] {
        assert_eq!(
            popover_backdrop_for_os(&palette, true),
            WindowBackdrop::Transparent
        );
        assert!(popup_surface_alpha(&palette, false, true) >= 0.90);
        assert!(popup_surface_alpha(&palette, true, true) >= 0.90);
        assert!(popup_gradient_alpha(0.84, true) >= 0.92);
    }

    // macOS preserves native vibrant blur/backdrop selection.
    assert_eq!(
        popover_backdrop_for_os(&solid_light, false),
        WindowBackdrop::Blurred
    );
    assert_eq!(
        popover_backdrop_for_os(&frosted_light, false),
        WindowBackdrop::Mica
    );
    assert_eq!(
        popover_backdrop_for_os(&frosted_dark, false),
        WindowBackdrop::MicaAlt
    );
    assert_eq!(
        popover_backdrop_for_os(&aurora, false),
        WindowBackdrop::Blurred
    );
    assert!((popup_gradient_alpha(0.84, false) - 0.84).abs() < 1e-6);

    // Compile-target wrapper matches cfg!(target_os = "windows").
    assert_eq!(
        popover_backdrop(&frosted_dark),
        popover_backdrop_for_os(&frosted_dark, cfg!(target_os = "windows"))
    );
}

#[core::prelude::v1::test]
fn masks_account_strings_when_privacy_enabled() {
    assert_eq!(
        mask_if_hidden("alice@example.com", false),
        "alice@example.com"
    );
    assert_eq!(
        mask_if_hidden("alice@example.com", true),
        "al•••@example.com"
    );
    assert_eq!(mask_if_hidden("Anthropic", true), "An••••ic");
    assert_eq!(mask_if_hidden("Zed", true), "••••");
}

#[core::prelude::v1::test]
fn quick_menu_height_scales_smoothly_within_bounds() {
    for scale in [0.90_f32, 1.0, 1.15, 1.25] {
        let h = desired_quick_menu_height(scale);
        assert!(
            (QUICK_MENU_MIN_HEIGHT..=QUICK_MENU_MAX_HEIGHT).contains(&h),
            "quick menu height {h} out of bounds for scale {scale}"
        );
    }
    assert_eq!(desired_quick_menu_height(1.0), 252.0);
    assert!(desired_quick_menu_height(1.25) >= desired_quick_menu_height(0.90));
}

#[core::prelude::v1::test]
fn visual_popover_tabs_align_cleanly_with_zero_empty_bottom_void() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui_kit::{TestAppContext, VisualTestContext, px};

    use crate::tray::{POPOVER_WIDTH, QUICK_MENU_WIDTH};

    let cases: Vec<(&str, TraySnapshot, PopoverTab)> = vec![
        ("agents-empty", TraySnapshot::default(), PopoverTab::Agents),
        (
            "agents-1",
            {
                let mut s = TraySnapshot::demo();
                s.agents.truncate(1);
                s
            },
            PopoverTab::Agents,
        ),
        (
            "agents-2",
            {
                let mut s = TraySnapshot::demo();
                s.agents.truncate(2);
                s
            },
            PopoverTab::Agents,
        ),
        ("agents-demo-3", TraySnapshot::demo(), PopoverTab::Agents),
        ("usage-demo", TraySnapshot::demo(), PopoverTab::Usage),
        (
            "requests-empty",
            TraySnapshot::default(),
            PopoverTab::Requests,
        ),
        ("requests-demo", TraySnapshot::demo(), PopoverTab::Requests),
        (
            "requests-paged",
            {
                let mut s = TraySnapshot::demo();
                s.recent_requests = (0..6)
                    .map(|i| crate::tray::TrayRequestItem {
                        request_id: format!("req-{i}"),
                        time_label: format!("14:30:0{i}"),
                        target: format!("claude-sonnet-{i}"),
                        agent_label: "Claude Code".into(),
                        latency_label: "420 ms".into(),
                        status: 200,
                        is_error: false,
                        tokens_label: Some("1.20K Token".into()),
                        tool_call_count: if i % 2 == 0 { 2 } else { 0 },
                    })
                    .collect();
                s
            },
            PopoverTab::Requests,
        ),
        ("tools-demo", TraySnapshot::demo(), PopoverTab::Tools),
    ];

    for (label, snap, tab) in cases {
        let desired_h = desired_popover_height(&snap, tab);
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                cx.update(gpui_kit::component::init);
                let store = TrayStore::new(snap.clone());
                let prefs = DesktopPrefs {
                    reduce_motion: true,
                    ..DesktopPrefs::default()
                };
                let dismiss_count = Arc::new(AtomicUsize::new(0));
                let dismiss_cb = dismiss_count.clone();
                let window_handle = cx.open_window(
                    gpui_kit::size(px(POPOVER_WIDTH), px(desired_h)),
                    move |window, cx| {
                        let mut v = TrayPopoverView::new(
                            store,
                            prefs,
                            PopoverAnchorEdge::Bottom,
                            1,
                            Arc::new(|_| {}),
                            Arc::new(move || {
                                dismiss_cb.fetch_add(1, Ordering::SeqCst);
                            }),
                            cx,
                        );
                        v.tab = tab;
                        v.observe_window(window, cx);
                        v
                    },
                );
                let mut vcx = VisualTestContext::from_window(window_handle.into(), &cx);
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    _ = window.draw(cx);
                });

                let tabs_b = vcx
                    .debug_bounds("tray-popover-tabs-track")
                    .expect("tabs track bounds");
                let body_b = vcx
                    .debug_bounds("tray-popover-body-content")
                    .expect("body content bounds");
                let footer_b = vcx
                    .debug_bounds("tray-popover-footer")
                    .expect("footer bounds");

                // Horizontal alignment: tabs track and body content share exact 16px outer gutter.
                assert!(
                    (f32::from(tabs_b.origin.x) - f32::from(body_b.origin.x)).abs() <= 0.5,
                    "{label}: tabs left {:?} != body left {:?}",
                    tabs_b.origin.x,
                    body_b.origin.x
                );
                assert!(
                    (f32::from(tabs_b.right()) - f32::from(body_b.right())).abs() <= 0.5,
                    "{label}: tabs right {:?} != body right {:?}",
                    tabs_b.right(),
                    body_b.right()
                );

                // Footer sits flush at the bottom of the fixed-height rounded card (1px outer border).
                assert!(
                    (f32::from(footer_b.bottom()) - (desired_h - 1.0)).abs() <= 2.0,
                    "{label}: footer bottom {:?} not flush with card height {desired_h}",
                    footer_b.bottom()
                );

                // Zero clipping / zero scrollbar: body fits strictly above the footer inside
                // the fixed height across every tab without overflow.
                assert!(
                    body_b.bottom() <= footer_b.origin.y,
                    "{label}: body bottom {:?} overflowed past footer top {:?} (fixed_h={desired_h})",
                    body_b.bottom(),
                    footer_b.origin.y
                );

                // Escape dismisses idempotently (on_dismiss called once).
                vcx.simulate_keystrokes("escape");
                vcx.run_until_parked();
                assert_eq!(
                    dismiss_count.load(Ordering::SeqCst),
                    1,
                    "{label}: Escape must invoke on_dismiss exactly once"
                );
            },
            None,
        );
    }

    // Also inspect right-click Quick Menu alignment & tight height.
    let qmenu_h = desired_quick_menu_height(1.0);
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            cx.update(gpui_kit::component::init);
            let store = TrayStore::new(TraySnapshot::demo());
            let prefs = DesktopPrefs {
                reduce_motion: true,
                ..DesktopPrefs::default()
            };
            let dismiss_count = Arc::new(AtomicUsize::new(0));
            let dismiss_cb = dismiss_count.clone();
            let window_handle = cx.open_window(
                gpui_kit::size(px(QUICK_MENU_WIDTH), px(qmenu_h)),
                move |window, cx| {
                    let mut v = TrayMenuView::new(
                        store,
                        prefs,
                        1,
                        Arc::new(|_| {}),
                        Arc::new(move || {
                            dismiss_cb.fetch_add(1, Ordering::SeqCst);
                        }),
                        cx,
                    );
                    v.observe_window(window, cx);
                    v
                },
            );
            let mut vcx = VisualTestContext::from_window(window_handle.into(), &cx);
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                _ = window.draw(cx);
            });

            let xs: Vec<f32> = [
                "tray-qmenu-label-0",
                "tray-qmenu-label-1",
                "tray-qmenu-label-2",
                "tray-qmenu-label-3",
                "tray-qmenu-label-4",
                "tray-qmenu-label-5",
            ]
            .into_iter()
            .map(|sel| {
                f32::from(
                    vcx.debug_bounds(sel)
                        .unwrap_or_else(|| panic!("missing {sel}"))
                        .origin
                        .x,
                )
            })
            .collect();
            let min_x = xs.iter().copied().fold(f32::INFINITY, f32::min);
            let max_x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            assert!(
                (max_x - min_x) <= 0.5,
                "quick menu row labels must share one vertical axis, got xs={xs:?}"
            );

            let last_row = vcx
                .debug_bounds("tray-qmenu-last-row")
                .expect("last quick menu row");
            let bottom_pad = qmenu_h - f32::from(last_row.bottom());
            assert!(
                (4.0..=14.0).contains(&bottom_pad),
                "quick menu bottom pad should be tight 4..=14px, got {bottom_pad:.1}px \
                 (qmenu_h={qmenu_h}, last_bottom={:?})",
                last_row.bottom()
            );

            vcx.simulate_keystrokes("escape");
            vcx.run_until_parked();
            assert_eq!(dismiss_count.load(Ordering::SeqCst), 1);
        },
        None,
    );

    // Pagination test: 10 AI tools inside fixed-height popover paginate cleanly (4 per page)
    // with zero scrollbars and zero overflow past the footer.
    let mut many_agents = TraySnapshot::demo();
    many_agents.agents = (0..10)
        .map(|i| TrayAgentItem {
            id: format!("agent-{i}"),
            agent_id: format!("{i}"),
            name: format!("AI Tool {i}"),
            active_model: "claude-sonnet-4".into(),
            provider_badge: "Anthropic".into(),
            synced: true,
            mode_label: "合并同步".into(),
            context_cap: None,
            global_context_cap: Some(524_288),
        })
        .collect();
    let fixed_h = fixed_popover_height(1.0);
    let captured_events = Arc::new(std::sync::Mutex::new(Vec::<TrayEvent>::new()));
    let captured_events_c = Arc::clone(&captured_events);
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            cx.update(gpui_kit::component::init);
            let store = TrayStore::new(many_agents.clone());
            let prefs = DesktopPrefs {
                reduce_motion: true,
                ..DesktopPrefs::default()
            };
            let events_cb = Arc::clone(&captured_events_c);
            let window_handle = cx.open_window(
                gpui_kit::size(px(POPOVER_WIDTH), px(fixed_h)),
                move |window, cx| {
                    let mut v = TrayPopoverView::new(
                        store,
                        prefs,
                        PopoverAnchorEdge::Bottom,
                        1,
                        Arc::new(move |ev| {
                            events_cb.lock().expect("lock").push(ev);
                        }),
                        Arc::new(|| {}),
                        cx,
                    );
                    v.observe_window(window, cx);
                    v
                },
            );
            let mut vcx = VisualTestContext::from_window(window_handle.into(), &cx);
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                _ = window.draw(cx);
            });
            assert!(vcx.debug_bounds("tray-agent-row-0").is_some());
            assert!(vcx.debug_bounds("tray-agent-row-3").is_some());
            assert!(
                vcx.debug_bounds("tray-agent-row-4").is_none(),
                "page 1 must render strictly 4 rows with zero scrolling"
            );
            let body_b = vcx
                .debug_bounds("tray-popover-body-content")
                .expect("body bounds");
            let footer_b = vcx
                .debug_bounds("tray-popover-footer")
                .expect("footer bounds");
            assert!(body_b.bottom() <= footer_b.origin.y);

            // Click context pill on the 4th (bottom) row: inline preset bar must fit inside
            // fixed popover bounds without overflowing the footer or resizing the window.
            let ctx_pill_3 = vcx
                .debug_bounds("tray-agent-ctx-pill-3")
                .expect("context pill on row 3");
            vcx.simulate_click(ctx_pill_3.center(), gpui_kit::Modifiers::none());
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                _ = window.draw(cx);
            });
            let bar_3 = vcx
                .debug_bounds("tray-agent-ctx-bar-3")
                .expect("inline context bar on row 3");
            let body_with_bar = vcx
                .debug_bounds("tray-popover-body-content")
                .expect("body bounds with bar");
            let footer_with_bar = vcx
                .debug_bounds("tray-popover-footer")
                .expect("footer bounds with bar");
            assert!(
                bar_3.bottom() <= footer_with_bar.origin.y
                    && body_with_bar.bottom() <= footer_with_bar.origin.y,
                "inline context preset bar must fit inside fixed popover headroom without scrollbars: bar={bar_3:?}, body={body_with_bar:?}, footer={footer_with_bar:?}"
            );

            // Click 256K preset chip (index 2): emits SetAgentContextCap and closes the bar.
            let opt_256k = vcx
                .debug_bounds("tray-agent-ctx-opt-3-2")
                .expect("256K preset chip");
            vcx.simulate_click(opt_256k.center(), gpui_kit::Modifiers::none());
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                _ = window.draw(cx);
            });
            assert!(vcx.debug_bounds("tray-agent-ctx-bar-3").is_none());
            assert_eq!(
                captured_events.lock().expect("lock").last(),
                Some(&TrayEvent::SetAgentContextCap {
                    agent_id: "3".into(),
                    cap: Some(262_144),
                })
            );

            let next_btn = vcx
                .debug_bounds("tray-agents-pager-next")
                .expect("next page button");
            vcx.simulate_click(next_btn.center(), gpui_kit::Modifiers::none());
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                _ = window.draw(cx);
            });
            assert!(
                vcx.debug_bounds("tray-agent-row-4").is_some(),
                "page 2 must display agent row 4 after clicking next pager button"
            );
            assert!(vcx.debug_bounds("tray-agent-row-0").is_none());

            // Clicking an agent name opens main window focused on that specific agent.
            let open_row_4 = vcx
                .debug_bounds("tray-agent-open-4")
                .expect("agent row 4 open hit area");
            vcx.simulate_click(open_row_4.center(), gpui_kit::Modifiers::none());
            vcx.run_until_parked();
            assert_eq!(
                captured_events.lock().expect("lock").last(),
                Some(&TrayEvent::OpenAgentInMainWindow("agent-4".into()))
            );
        },
        None,
    );
}
