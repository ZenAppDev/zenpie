use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cpui::{App, Bitmap, ClipboardImage, Context, Key, Offscreen, Snapshot, Ui};

use crate::prefs::DesktopPrefs;
use crate::tokens::{AccentPreset, AppearanceMode, Palette, ThemePreset, WindowBackdrop};
use crate::tray::{
    OpenButtonPlacement, POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT,
    POPOVER_WIDTH, POPUP_OUTSIDE_CLICK_GRACE, PopoverAnchorEdge, QUICK_MENU_MAX_HEIGHT,
    QUICK_MENU_MIN_HEIGHT, QUICK_MENU_WIDTH, TrayAgentItem, TrayQuotaItem, TrayRequestItem,
    TraySnapshot, TrayStore, open_button_placement,
};
use crate::ui::{build_font_set, palette_to_cpui_theme};

use super::*;

fn snapshot_stats(snap: &Snapshot) -> (usize, usize) {
    let Some(&corner) = snap.pixels.first() else {
        return (0, 0);
    };
    let mut distinct = BTreeSet::new();
    let mut non_corner = 0usize;
    for &px in &snap.pixels {
        if px != corner {
            non_corner += 1;
        }
        distinct.insert(px & 0x00FF_FFFF);
    }
    (distinct.len(), non_corner)
}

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

struct PopoverApp(TrayPopoverView);
impl App for PopoverApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.0.render_ui(ui);
    }
}

struct MenuApp(TrayMenuView);
impl App for MenuApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.0.render_ui(ui);
    }
}

#[core::prelude::v1::test]
fn cpui_tray_popover_renders_all_tabs_edges_and_themes_without_overflow() {
    let fonts = build_font_set(None, None);
    let h = fixed_popover_height(1.0);
    let mut many_items = TraySnapshot::demo();
    many_items.agents = (0..10)
        .map(|i| TrayAgentItem {
            id: format!("agent-{i}"),
            agent_id: format!("{i}"),
            name: format!("AI Tool {i}"),
            active_model: "claude-sonnet-4".into(),
            provider_badge: "Anthropic".into(),
            synced: true,
            mode_label: "合并同步".into(),
            context_cap: (i % 2 == 0).then_some(262_144),
            global_context_cap: Some(524_288),
        })
        .collect();
    many_items.recent_requests = (0..6)
        .map(|i| TrayRequestItem {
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

    let mut theme_pixels: Vec<Vec<u32>> = Vec::new();
    for (preset, mode) in [
        (ThemePreset::GraphiteLight, AppearanceMode::Light),
        (ThemePreset::GraphiteDark, AppearanceMode::Dark),
        (ThemePreset::SakuraGlass, AppearanceMode::Light),
        (ThemePreset::FrostedObsidian, AppearanceMode::Dark),
    ] {
        let prefs = DesktopPrefs {
            theme_preset: preset,
            appearance_mode: mode,
            reduce_motion: true,
            ..DesktopPrefs::default()
        };
        let palette = prefs.resolve_palette(mode == AppearanceMode::Dark);
        let cpui_theme = palette_to_cpui_theme(&palette, true);

        for (tab, snap, edge) in [
            (
                PopoverTab::Agents,
                TraySnapshot::default(),
                PopoverAnchorEdge::Bottom,
            ),
            (
                PopoverTab::Agents,
                many_items.clone(),
                PopoverAnchorEdge::Bottom,
            ),
            (
                PopoverTab::Usage,
                many_items.clone(),
                PopoverAnchorEdge::Top,
            ),
            (
                PopoverTab::Requests,
                many_items.clone(),
                PopoverAnchorEdge::Bottom,
            ),
            (
                PopoverTab::Tools,
                many_items.clone(),
                PopoverAnchorEdge::Top,
            ),
        ] {
            let mut view = TrayPopoverView::new(
                TrayStore::new(snap),
                prefs.clone(),
                edge,
                Arc::new(|_| {}),
                Arc::new(|| {}),
            );
            view.set_tab(tab);
            let mut app = PopoverApp(view);
            let mut target = Offscreen::with_fonts(POPOVER_WIDTH, h, 1.0, &fonts)
                .expect("popover offscreen")
                .transparent(true);
            let mut ctx = Context::new(cpui_theme);
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);

            let rendered = target.snapshot();
            assert_eq!((rendered.width, rendered.height), (440, 392));
            // 16px rounded card leaves the outer (0, 0) corner transparent.
            assert_eq!(rendered.pixels[0] >> 24, 0, "rounded corner must be clear");
            let (colors, non_corner) = snapshot_stats(rendered);
            assert!(
                colors >= 5 && non_corner > 10_000,
                "popover {preset:?}/{tab:?}/{edge:?} rendered blank: colors={colors}, non_corner={non_corner}"
            );
            // Middle body band (y=104..320, x=24..416) must render non-collapsed tonal_panel content.
            let mut body_colors = BTreeSet::new();
            let mut body_non_bg = 0usize;
            let body_bg = rendered.pixels[104 * rendered.width as usize + 24];
            for y in 104..320usize {
                let row = y * rendered.width as usize;
                for x in 24..416usize {
                    let px = rendered.pixels[row + x];
                    if px != body_bg {
                        body_non_bg += 1;
                    }
                    if (x + y) % 7 == 0 {
                        body_colors.insert(px & 0x00FF_FFFF);
                    }
                }
            }
            assert!(
                body_colors.len() >= 4 && body_non_bg > 1_500,
                "popover body collapsed for {preset:?}/{tab:?}/{edge:?}: body_colors={}, body_non_bg={body_non_bg}",
                body_colors.len()
            );

            // Every accessible node stays inside the fixed 440x392 bounds (zero overflow).
            for (_, node) in &ctx.accessibility().nodes {
                if let Some(b) = node.bounds() {
                    assert!(
                        b.x0 >= -1.0
                            && b.y0 >= -1.0
                            && b.x1 <= f64::from(POPOVER_WIDTH) + 1.0
                            && b.y1 <= f64::from(h) + 1.0,
                        "node out of 440x392 popover bounds in {preset:?}/{tab:?}: {b:?}"
                    );
                }
            }

            if tab == PopoverTab::Agents
                && edge == PopoverAnchorEdge::Bottom
                && !app.0.store.snapshot().agents.is_empty()
            {
                theme_pixels.push(rendered.pixels.clone());
            }
        }
    }

    assert_eq!(theme_pixels.len(), 4);
    for i in 0..theme_pixels.len() {
        for j in (i + 1)..theme_pixels.len() {
            assert_ne!(
                theme_pixels[i], theme_pixels[j],
                "themes {i} and {j} must produce distinct rendered frames"
            );
        }
    }
}

#[core::prelude::v1::test]
fn cpui_tray_popover_handles_number_keys_escape_and_blur_dismiss() {
    let fonts = build_font_set(None, None);
    let h = fixed_popover_height(1.0);
    let dismiss_count = Arc::new(AtomicUsize::new(0));
    let dismiss_cb = Arc::clone(&dismiss_count);

    let view = TrayPopoverView::new(
        TrayStore::new(TraySnapshot::demo()),
        DesktopPrefs::default(),
        PopoverAnchorEdge::Bottom,
        Arc::new(|_| {}),
        Arc::new(move || {
            dismiss_cb.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let mut app = PopoverApp(view);
    let mut target = Offscreen::with_fonts(POPOVER_WIDTH, h, 1.0, &fonts)
        .expect("offscreen")
        .transparent(true);
    let mut ctx = Context::new(cpui::Theme::light());
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.0.active_tab(), PopoverTab::Agents);

    // Keys 2 -> 3 -> 4 -> 1 switch tabs cleanly.
    ctx.input.text.push('2');
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.0.active_tab(), PopoverTab::Usage);

    ctx.input.text.push('3');
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.0.active_tab(), PopoverTab::Requests);

    ctx.input.text.push('4');
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.0.active_tab(), PopoverTab::Tools);

    // Escape dismisses idempotently (on_dismiss called once, requests window close).
    ctx.input.keys.push(Key::Escape);
    let out = ctx.frame(&mut target, &mut app);
    assert!(out.close_window);
    assert_eq!(dismiss_count.load(Ordering::SeqCst), 1);

    ctx.input.keys.push(Key::Escape);
    ctx.frame(&mut target, &mut app);
    assert_eq!(dismiss_count.load(Ordering::SeqCst), 1);

    // Separate instance verifies blur-to-hide after grace window.
    let blur_count = Arc::new(AtomicUsize::new(0));
    let blur_cb = Arc::clone(&blur_count);
    let mut blur_view = TrayPopoverView::new(
        TrayStore::new(TraySnapshot::demo()),
        DesktopPrefs::default(),
        PopoverAnchorEdge::Bottom,
        Arc::new(|_| {}),
        Arc::new(move || {
            blur_cb.fetch_add(1, Ordering::SeqCst);
        }),
    );
    blur_view.opened_at = Instant::now() - POPUP_OUTSIDE_CLICK_GRACE - Duration::from_millis(50);
    let mut blur_app = PopoverApp(blur_view);
    let mut blur_ctx = Context::new(cpui::Theme::light());
    blur_ctx.set_window_focused(true);
    blur_ctx.frame(&mut target, &mut blur_app);
    assert_eq!(blur_count.load(Ordering::SeqCst), 0);

    blur_ctx.set_window_focused(false);
    let blur_out = blur_ctx.frame(&mut target, &mut blur_app);
    assert!(blur_out.close_window);
    assert_eq!(blur_count.load(Ordering::SeqCst), 1);
}

#[core::prelude::v1::test]
fn cpui_tray_quick_menu_renders_themes_and_dismisses_on_escape() {
    let fonts = build_font_set(None, None);
    let h = desired_quick_menu_height(1.0);
    let dismiss_count = Arc::new(AtomicUsize::new(0));
    let dismiss_cb = Arc::clone(&dismiss_count);

    let mut light_pixels = Vec::new();
    let mut dark_pixels = Vec::new();

    for (preset, mode, slot) in [
        (
            ThemePreset::GraphiteLight,
            AppearanceMode::Light,
            &mut light_pixels,
        ),
        (
            ThemePreset::FrostedObsidian,
            AppearanceMode::Dark,
            &mut dark_pixels,
        ),
    ] {
        let prefs = DesktopPrefs {
            theme_preset: preset,
            appearance_mode: mode,
            reduce_motion: true,
            ..DesktopPrefs::default()
        };
        let palette = prefs.resolve_palette(mode == AppearanceMode::Dark);
        let mut app = MenuApp(TrayMenuView::new(
            TrayStore::new(TraySnapshot::demo()),
            prefs,
            Arc::new(|_| {}),
            Arc::new(|| {}),
        ));
        let mut target = Offscreen::with_fonts(QUICK_MENU_WIDTH, h, 1.0, &fonts)
            .expect("menu offscreen")
            .transparent(true);
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (248, 252));
        assert_eq!(
            snap.pixels[0] >> 24,
            0,
            "14px rounded menu corner must be clear"
        );
        let (colors, non_corner) = snapshot_stats(snap);
        assert!(colors >= 4 && non_corner > 5_000);
        *slot = snap.pixels.clone();
    }
    assert_ne!(light_pixels, dark_pixels);

    let mut app = MenuApp(TrayMenuView::new(
        TrayStore::new(TraySnapshot::demo()),
        DesktopPrefs::default(),
        Arc::new(|_| {}),
        Arc::new(move || {
            dismiss_cb.fetch_add(1, Ordering::SeqCst);
        }),
    ));
    let mut target = Offscreen::with_fonts(QUICK_MENU_WIDTH, h, 1.0, &fonts)
        .expect("menu offscreen")
        .transparent(true);
    let mut ctx = Context::new(cpui::Theme::light());
    ctx.frame(&mut target, &mut app);
    ctx.input.keys.push(Key::Escape);
    let out = ctx.frame(&mut target, &mut app);
    assert!(out.close_window);
    assert_eq!(dismiss_count.load(Ordering::SeqCst), 1);
}

fn maybe_dump_screenshot(name: &str, snap: &Snapshot) {
    let Ok(dir) = std::env::var("ZENPIE_TRAY_SCREENSHOT_DIR") else {
        return;
    };
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        let a = (px >> 24) as u8;
        let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
    let png = ClipboardImage::from_bitmap(&bmp)
        .expect("png encode")
        .into_png();
    let out = std::path::Path::new(&dir).join(name);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(&out, png).expect("write tray screenshot");
}

#[core::prelude::v1::test]
fn recent_requests_tab_fills_panel_without_pagination_or_bottom_gap() {
    let fonts = build_font_set(None, None);
    let demo = TraySnapshot::demo();
    assert!(
        demo.recent_requests.len() > REQUESTS_VISIBLE_COUNT,
        "demo fixture should exceed visible cap to prove excess items do not render a pager"
    );

    for scale in [0.90_f32, 1.0, 1.15, 1.25] {
        let h = fixed_popover_height(scale);
        let prefs = DesktopPrefs {
            theme_preset: ThemePreset::GraphiteDark,
            appearance_mode: AppearanceMode::Dark,
            text_scale: scale,
            reduce_motion: true,
            ..DesktopPrefs::default()
        };
        let palette = prefs.resolve_palette(true);
        let mut view = TrayPopoverView::new(
            TrayStore::new(demo.clone()),
            prefs,
            PopoverAnchorEdge::Bottom,
            Arc::new(|_| {}),
            Arc::new(|| {}),
        );
        view.set_tab(PopoverTab::Requests);
        let mut app = PopoverApp(view);
        let mut target = Offscreen::with_fonts(POPOVER_WIDTH, h, 1.0, &fonts)
            .expect("requests offscreen")
            .transparent(true);
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        if (scale - 1.0).abs() < 1e-3 {
            maybe_dump_screenshot("tray-popover-requests-dark.png", target.snapshot());
        }

        let panel_rect = app
            .0
            .test_probes
            .requests_panel_rect
            .expect("requests panel rect must be laid out");
        let row_rects = &app.0.test_probes.request_row_rects;
        assert_eq!(
            row_rects.len(),
            REQUESTS_VISIBLE_COUNT,
            "scale {scale}: must render exactly {REQUESTS_VISIBLE_COUNT} visible request rows without pagination"
        );
        for (i, req) in demo
            .recent_requests
            .iter()
            .take(REQUESTS_VISIBLE_COUNT)
            .enumerate()
        {
            assert_eq!(
                row_rects[i].0, req.time_label,
                "scale {scale}: row {i} time mismatch"
            );
            assert!(
                row_rects[i].1.y + row_rects[i].1.h <= h + 1.0,
                "scale {scale}: row {i} overflowed popover height {h}: {:?}",
                row_rects[i].1
            );
        }
        assert!(
            !row_rects
                .iter()
                .any(|(t, _)| t == &demo.recent_requests[REQUESTS_VISIBLE_COUNT].time_label),
            "scale {scale}: items past REQUESTS_VISIBLE_COUNT must stay hidden without pagination"
        );

        // Panel bottom sits flush against the 10px body bottom padding above the 46px footer,
        // and the last row fills all the way to the panel bottom edge (zero bottom gap).
        let footer_top = h - 46.0;
        let panel_bottom = panel_rect.y + panel_rect.h;
        let panel_to_footer_gap = footer_top - panel_bottom;
        assert!(
            (panel_to_footer_gap - 10.0).abs() <= 2.5,
            "scale {scale}: panel bottom {panel_bottom:.1} left gap {panel_to_footer_gap:.1}px above footer {footer_top:.1}"
        );
        let last_row = row_rects.last().expect("last row").1;
        let last_row_bottom_gap = panel_bottom - (last_row.y + last_row.h);
        assert!(
            last_row_bottom_gap <= 3.0,
            "scale {scale}: last request row bottom {:.1} left {last_row_bottom_gap:.1}px gap inside panel bottom {panel_bottom:.1}",
            last_row.y + last_row.h
        );
    }
}

#[core::prelude::v1::test]
fn usage_tab_switch_emits_cached_quota_event_and_tools_tab_shows_plain_labels() {
    let fonts = build_font_set(None, None);
    let h = fixed_popover_height(1.0);
    let events: Arc<std::sync::Mutex<Vec<TrayEvent>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);

    let mut live_snap = TraySnapshot::demo();
    live_snap.demo_mode = false;
    let view = TrayPopoverView::new(
        TrayStore::new(live_snap),
        DesktopPrefs::default(),
        PopoverAnchorEdge::Bottom,
        Arc::new(move |ev| {
            events_cb.lock().expect("lock").push(ev);
        }),
        Arc::new(|| {}),
    );
    let mut app = PopoverApp(view);
    let mut target = Offscreen::with_fonts(POPOVER_WIDTH, h, 1.0, &fonts)
        .expect("offscreen")
        .transparent(true);
    let mut ctx = Context::new(cpui::Theme::light());
    ctx.frame(&mut target, &mut app);

    // Switching to Usage via key '2' emits EnsureQuotasCached (NOT unconditional RefreshQuotas).
    ctx.input.text.push('2');
    ctx.frame(&mut target, &mut app);
    assert_eq!(
        *events.lock().expect("lock"),
        vec![TrayEvent::EnsureQuotasCached]
    );

    // Switching to Tools via key '4' shows grouped MCP count and jargon-free tags.
    ctx.input.text.push('4');
    ctx.frame(&mut target, &mut app);
    maybe_dump_screenshot("tray-popover-tools-light.png", target.snapshot());
    assert_eq!(
        app.0.test_probes.mcp_header_text.as_deref(),
        Some("已启用 · 3 项")
    );
    assert_eq!(
        app.0.test_probes.mcp_rows,
        vec![
            ("联网搜索工具".to_string(), "扩展工具".to_string()),
            ("多模态生成工具".to_string(), "扩展工具".to_string()),
            ("文档检索服务".to_string(), "demo-docs".to_string()),
        ]
    );
    assert!(
        !app.0
            .test_probes
            .mcp_rows
            .iter()
            .any(|(_, tag)| tag.starts_with("tool:")),
        "internal `tool:` prefix must never leak into tray UI"
    );
}

#[core::prelude::v1::test]
fn quick_menu_renders_clean_copy_and_high_contrast_in_light_and_dark_themes() {
    let fonts = build_font_set(None, None);
    let h = desired_quick_menu_height(1.0);

    for (preset, mode) in [
        (ThemePreset::GraphiteLight, AppearanceMode::Light),
        (ThemePreset::GraphiteDark, AppearanceMode::Dark),
        (ThemePreset::FrostedObsidian, AppearanceMode::Dark),
    ] {
        let prefs = DesktopPrefs {
            theme_preset: preset,
            appearance_mode: mode,
            reduce_motion: true,
            ..DesktopPrefs::default()
        };
        let is_dark = mode == AppearanceMode::Dark;
        let palette = prefs.resolve_palette(is_dark);
        let mut app = MenuApp(TrayMenuView::new(
            TrayStore::new(TraySnapshot::demo()),
            prefs,
            Arc::new(|_| {}),
            Arc::new(|| {}),
        ));
        let mut target = Offscreen::with_fonts(QUICK_MENU_WIDTH, h, 1.0, &fonts)
            .expect("menu offscreen")
            .transparent(true);
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        let labels = &app.0.rendered_labels;
        assert!(labels.iter().any(|l| l == "打开 ZenPie 主窗口"));
        assert!(labels.iter().any(|l| l == "复制服务地址"));
        assert!(labels.iter().any(|l| l == "仅退出界面"));
        assert!(labels.iter().any(|l| l == "全部退出（含本地服务）"));
        assert!(!labels.iter().any(|l| l.contains("状态浮窗")));
        assert!(!labels.iter().any(|l| l.contains("快捷操作浮层")));

        // Verify luminance separation between background and rendered text pixels (prevents dark-on-dark).
        let snap = target.snapshot();
        let file_name = match preset {
            ThemePreset::GraphiteLight => "tray-quick-menu-light.png",
            ThemePreset::GraphiteDark => "tray-quick-menu-dark.png",
            ThemePreset::FrostedObsidian => "tray-quick-menu-obsidian.png",
            _ => "tray-quick-menu.png",
        };
        maybe_dump_screenshot(file_name, snap);
        let mut min_lum = 255u32;
        let mut max_lum = 0u32;
        for y in 12..(snap.height as usize - 12) {
            for x in 12..(snap.width as usize - 12) {
                let px = snap.pixels[y * snap.width as usize + x];
                if (px >> 24) < 200 {
                    continue;
                }
                let r = (px >> 16) & 0xFF;
                let g = (px >> 8) & 0xFF;
                let b = px & 0xFF;
                let lum = (299 * r + 587 * g + 114 * b) / 1000;
                min_lum = min_lum.min(lum);
                max_lum = max_lum.max(lum);
            }
        }
        assert!(
            max_lum.saturating_sub(min_lum) >= 120,
            "{preset:?}: insufficient contrast range ({min_lum}..={max_lum})"
        );
    }
}

#[core::prelude::v1::test]
fn usage_tab_without_usage_plugin_paginates_two_quotas_and_keeps_footer_inside_popover() {
    use crate::shell::PageId;

    let fonts = build_font_set(None, None);
    let h = fixed_popover_height(1.0);
    let mut snap = TraySnapshot::demo();
    snap.demo_mode = false;
    snap.usage_available = false;
    snap.quotas = (0..6)
        .map(|i| TrayQuotaItem {
            plugin_id: format!("provider-q{i}"),
            provider_id: format!("q{i}"),
            label: format!("Provider Quota {i}"),
            remaining_text: format!("剩余 {}%", 80 - i * 10),
            used_pct: Some(20.0 + (i as f32) * 10.0),
            reset_hint: Some("5 小时窗口".into()),
            healthy: true,
        })
        .collect();

    let events: Arc<std::sync::Mutex<Vec<TrayEvent>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    let prefs = DesktopPrefs {
        theme_preset: ThemePreset::GraphiteDark,
        appearance_mode: AppearanceMode::Dark,
        reduce_motion: true,
        ..DesktopPrefs::default()
    };
    let palette = prefs.resolve_palette(true);
    let mut view = TrayPopoverView::new(
        TrayStore::new(snap),
        prefs,
        PopoverAnchorEdge::Bottom,
        Arc::new(move |ev| {
            events_cb.lock().expect("lock").push(ev);
        }),
        Arc::new(|| {}),
    );
    view.set_tab(PopoverTab::Usage);
    let mut app = PopoverApp(view);
    let mut target = Offscreen::with_fonts(POPOVER_WIDTH, h, 1.0, &fonts)
        .expect("usage offscreen")
        .transparent(true);
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    // 1. Install banner + exactly 2 quota rows render on page 1 (6 items -> 3 pages of 2).
    let banner_rect = app
        .0
        .test_probes
        .usage_install_banner_rect
        .expect("usage install banner must be rendered when usage_available = false");
    assert!(banner_rect.y >= 90.0 && banner_rect.y + banner_rect.h <= h);

    let quota_rows = &app.0.test_probes.usage_quota_row_rects;
    assert_eq!(
        quota_rows.len(),
        QUOTAS_PER_PAGE_WITH_BANNER,
        "when usage plugin banner is visible, usage tab must render 2 quota rows per page"
    );
    assert_eq!(quota_rows[0].0, "Provider Quota 0");
    assert_eq!(quota_rows[1].0, "Provider Quota 1");

    // 2. Footer and `打开主窗口` button stay strictly inside fixed_popover_height(1.0) without clipping.
    let footer_rect = app
        .0
        .test_probes
        .footer_rect
        .expect("footer must be rendered");
    let open_btn_rect = app
        .0
        .test_probes
        .open_main_button_rect
        .expect("open main window button must be rendered in Windows bottom footer");
    assert!(
        footer_rect.y >= 0.0 && footer_rect.y + footer_rect.h <= h + 0.5,
        "footer overflowed {h}px popover: {footer_rect:?}"
    );
    assert!(
        open_btn_rect.y >= footer_rect.y
            && open_btn_rect.y + open_btn_rect.h <= h + 0.5
            && open_btn_rect.h >= 28.0,
        "open main window button clipped or pushed outside popover: {open_btn_rect:?}"
    );
    let last_quota_bottom = quota_rows[1].1.y + quota_rows[1].1.h;
    assert!(
        last_quota_bottom <= footer_rect.y - 6.0,
        "2nd quota row ({last_quota_bottom:.1}) must fit above footer ({:.1}) without clipping",
        footer_rect.y
    );

    // 3. Every accessibility node fits strictly inside fixed_popover_height(1.0).
    for (_, node) in &ctx.accessibility().nodes {
        if let Some(b) = node.bounds() {
            assert!(
                b.x0 >= -1.0
                    && b.y0 >= -1.0
                    && b.x1 <= f64::from(POPOVER_WIDTH) + 1.0
                    && b.y1 <= f64::from(h) + 1.0,
                "node overflowed 440x{h} popover when usage_available=false: {b:?}"
            );
        }
    }

    // 4. Clicking `管理 →` when `!snap.usage_available` opens `PageId::Providers`.
    let manage_rect = app
        .0
        .test_probes
        .usage_manage_link_rect
        .expect("`管理 →` link rect must be laid out");
    assert!(manage_rect.y >= 0.0 && manage_rect.y + manage_rect.h <= h);
    let cx = manage_rect.x + manage_rect.w * 0.5;
    let cy = manage_rect.y + manage_rect.h * 0.5;
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut app);
    ctx.input.pointer = Some((cx, cy));
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut app);

    assert!(
        events
            .lock()
            .expect("lock")
            .contains(&TrayEvent::OpenMainWindow(Some(PageId::Providers))),
        "clicking `管理 →` when usage plugin is unavailable must open PageId::Providers"
    );

    // 5. Repeat at MAX_TEXT_SCALE (1.25) to guarantee zero footer/button clipping at large text scale.
    let h_125 = fixed_popover_height(1.25);
    let prefs_125 = DesktopPrefs {
        text_scale: 1.25,
        theme_preset: ThemePreset::GraphiteDark,
        appearance_mode: AppearanceMode::Dark,
        reduce_motion: true,
        ..DesktopPrefs::default()
    };
    let mut snap_125 = TraySnapshot::demo();
    snap_125.demo_mode = false;
    snap_125.usage_available = false;
    snap_125.quotas = (0..6)
        .map(|i| TrayQuotaItem {
            plugin_id: format!("provider-q{i}"),
            provider_id: format!("q{i}"),
            label: format!("Provider Quota Long Label {i}"),
            remaining_text: format!("剩余 {}%", 80 - i * 10),
            used_pct: Some(20.0 + (i as f32) * 10.0),
            reset_hint: Some("5 小时窗口".into()),
            healthy: true,
        })
        .collect();
    let mut view_125 = TrayPopoverView::new(
        TrayStore::new(snap_125),
        prefs_125,
        PopoverAnchorEdge::Bottom,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    );
    view_125.set_tab(PopoverTab::Usage);
    let mut app_125 = PopoverApp(view_125);
    let mut target_125 = Offscreen::with_fonts(POPOVER_WIDTH, h_125, 1.0, &fonts)
        .expect("usage 1.25 offscreen")
        .transparent(true);
    let mut ctx_125 = Context::new(palette_to_cpui_theme(&palette, true));
    ctx_125.frame(&mut target_125, &mut app_125);
    ctx_125.frame(&mut target_125, &mut app_125);

    let footer_125 = app_125
        .0
        .test_probes
        .footer_rect
        .expect("footer at 1.25 scale");
    let open_btn_125 = app_125
        .0
        .test_probes
        .open_main_button_rect
        .expect("open button at 1.25 scale");
    assert!(
        footer_125.y + footer_125.h <= h_125 + 0.5
            && open_btn_125.y + open_btn_125.h <= h_125 + 0.5,
        "footer or open button overflowed {h_125}px popover at 1.25 text scale: footer={footer_125:?}, btn={open_btn_125:?}"
    );
}
