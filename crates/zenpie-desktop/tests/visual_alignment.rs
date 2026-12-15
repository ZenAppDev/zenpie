//! CPUI `Offscreen` visual rendering, theme variation, tray geometry, and layout alignment
//! regression tests.
//!
//! Covers:
//! - All 17 stable `PageId` keys rendered headlessly via `cpui::Offscreen` + `cpui::Context`
//!   with non-blank pixel & valid PNG verification;
//! - Light / Dark / Translucent Glass (`SakuraGlass` / `FrostedObsidian`) theme pixel divergence
//!   and luminance ordering;
//! - Responsive sidebar collapse geometry & design-token alignment invariants (including the
//!   `24 + 14 + 1 = 39px` 2D allocation matrix header indent contract);
//! - Multi-DPI Windows / macOS tray popover (`440×392`) and quick menu (`248×252`) placement
//!   geometry and transparent rounded-corner offscreen rendering.

use std::collections::BTreeSet;
use std::sync::Arc;

use cpui::{App, Bitmap, ClipboardImage, Context, Locale, Offscreen, Snapshot, Ui};
use zenpie_desktop::prefs::DesktopPrefs;
use zenpie_desktop::shell::{PageId, SettingsSection};
use zenpie_desktop::tokens::{
    AccentPreset, AppearanceMode, Palette, ThemeMode, ThemePreset, WindowBackdrop,
    sidebar_collapsed, size,
};
use zenpie_desktop::tray::{
    POPOVER_FIXED_HEIGHT, POPOVER_SCREEN_MARGIN, POPOVER_WIDTH, PopoverAnchorEdge,
    QUICK_MENU_WIDTH, RectF, TrayAnchor, TraySnapshot, TrayStore, compute_popover_placement,
    compute_quick_menu_placement, logical_rect_to_physical, physical_rect_to_logical,
};
use zenpie_desktop::tray_popover::{
    PopoverTab, TrayMenuView, TrayPopoverView, desired_quick_menu_height, fixed_popover_height,
    popover_backdrop_for_os,
};
use zenpie_desktop::ui::{ShellView, build_font_set, palette_to_cpui_theme};

fn all_18_pages() -> Vec<PageId> {
    vec![
        PageId::Overview,
        PageId::Agents,
        PageId::AgentDefaults,
        PageId::Mcp,
        PageId::Skills,
        PageId::GlobalRules,
        PageId::Providers,
        PageId::Routing,
        PageId::Gateway,
        PageId::Usage,
        PageId::Requests,
        PageId::Logs,
        PageId::Plugins,
        PageId::Settings(SettingsSection::Appearance),
        PageId::Settings(SettingsSection::Network),
        PageId::Settings(SettingsSection::General),
        PageId::Settings(SettingsSection::Sync),
        PageId::Settings(SettingsSection::About),
    ]
}

fn encode_png(snap: &Snapshot, transparent: bool) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        let a = if transparent { (px >> 24) as u8 } else { 0xFF };
        let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
    ClipboardImage::from_bitmap(&bmp)
        .expect("png encode")
        .into_png()
}

fn pixel_stats(snap: &Snapshot) -> (usize, usize, f64) {
    let Some(&bg) = snap.pixels.first() else {
        return (0, 0, 0.0);
    };
    let mut distinct = BTreeSet::new();
    let mut non_bg = 0usize;
    let mut luma_sum = 0.0_f64;
    let step = (snap.pixels.len() / 25_000).max(1);
    let mut sampled = 0usize;
    for (idx, &px) in snap.pixels.iter().enumerate() {
        if px != bg {
            non_bg += 1;
        }
        if idx % step == 0 {
            distinct.insert(px & 0x00FF_FFFF);
            let r = f64::from((px >> 16) & 0xFF);
            let g = f64::from((px >> 8) & 0xFF);
            let b = f64::from(px & 0xFF);
            luma_sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
            sampled += 1;
        }
    }
    let mean_luma = if sampled > 0 {
        luma_sum / sampled as f64
    } else {
        0.0
    };
    (distinct.len(), non_bg, mean_luma)
}

#[core::prelude::v1::test]
fn all_18_stable_pages_render_non_blank_pngs_in_cpui_offscreen() {
    let pages = all_18_pages();
    assert_eq!(pages.len(), 18);
    let fonts = build_font_set(None, None);

    let mut rendered_pages: Vec<(String, Vec<u32>)> = Vec::with_capacity(18);
    let preset = ThemeMode::Light.default_preset();
    let palette = Palette::for_preset(preset, AccentPreset::Graphite);
    for page in pages {
        let mut view = ShellView::new(page.clone(), ThemeMode::Light, page == PageId::Agents)
            .with_preview_live()
            .with_preview_appearance(preset, AppearanceMode::Light, AccentPreset::Graphite, true);

        let mut target = Offscreen::with_fonts(1240.0, 800.0, 1.0, &fonts).expect("offscreen");
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(Locale::zh_cn());
        ctx.frame(&mut target, &mut view);
        ctx.frame(&mut target, &mut view);

        let snap = target.snapshot();
        assert_eq!((snap.width, snap.height), (1240, 800));
        let (colors, non_bg, _) = pixel_stats(snap);
        assert!(
            colors >= 5 && non_bg > 5_000,
            "page {} rendered blank (colors={colors}, non_bg={non_bg})",
            page.as_key()
        );

        let png = encode_png(snap, false);
        assert!(
            png.starts_with(b"\x89PNG\r\n\x1a\n") && png.len() > 256,
            "invalid PNG for page {}",
            page.as_key()
        );
        rendered_pages.push((page.as_key(), snap.pixels.clone()));
    }

    // All 17 live pages under the same theme must render distinct frames (no fallback stub collisions).
    for i in 0..rendered_pages.len() {
        for j in (i + 1)..rendered_pages.len() {
            assert_ne!(
                rendered_pages[i].1, rendered_pages[j].1,
                "live pages {} and {} rendered identical frames",
                rendered_pages[i].0, rendered_pages[j].0
            );
        }
    }
}

#[core::prelude::v1::test]
fn theme_presets_light_dark_and_glass_produce_distinct_visual_renders() {
    let fonts = build_font_set(None, None);
    let cases = [
        ("light", ThemePreset::GraphiteLight, AppearanceMode::Light),
        ("dark", ThemePreset::GraphiteDark, AppearanceMode::Dark),
        (
            "sakura-glass",
            ThemePreset::SakuraGlass,
            AppearanceMode::Light,
        ),
        (
            "frosted-obsidian",
            ThemePreset::FrostedObsidian,
            AppearanceMode::Dark,
        ),
    ];

    let mut rendered: Vec<(&str, Vec<u32>, f64)> = Vec::new();
    for (name, preset, appearance) in cases {
        let dark = appearance.resolve_dark(preset, preset.is_dark());
        let palette = Palette::resolve(preset, AccentPreset::Graphite, dark);
        let mode = if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        let mut view = ShellView::new(PageId::Overview, mode, false)
            .with_preview_live()
            .with_preview_appearance(preset, appearance, AccentPreset::Graphite, true);
        let mut target = Offscreen::with_fonts(1120.0, 720.0, 1.0, &fonts).expect("offscreen");
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(Locale::zh_cn());
        ctx.frame(&mut target, &mut view);
        ctx.frame(&mut target, &mut view);

        let snap = target.snapshot();
        let (colors, non_bg, luma) = pixel_stats(snap);
        assert!(
            colors >= 6 && non_bg > 5_000,
            "theme {name} rendered blank: colors={colors}, non_bg={non_bg}"
        );
        rendered.push((name, snap.pixels.clone(), luma));
    }

    // Light themes must be noticeably brighter than dark themes.
    assert!(
        rendered[0].2 > rendered[1].2 + 60.0,
        "light luma {:.1} should exceed dark luma {:.1}",
        rendered[0].2,
        rendered[1].2
    );
    assert!(
        rendered[2].2 > rendered[3].2 + 40.0,
        "sakura glass luma {:.1} should exceed frosted obsidian luma {:.1}",
        rendered[2].2,
        rendered[3].2
    );

    // All four themes must produce distinct pixel buffers.
    for i in 0..rendered.len() {
        for j in (i + 1)..rendered.len() {
            assert_ne!(
                rendered[i].1, rendered[j].1,
                "themes {} and {} must not render identical frames",
                rendered[i].0, rendered[j].0
            );
        }
    }
}

#[core::prelude::v1::test]
fn layout_constants_and_responsive_sidebar_collapse_align_strictly() {
    // Core shell geometry & concentric radius invariants.
    assert_eq!(size::SIDEBAR_W, 228.0);
    assert_eq!(size::SIDEBAR_COLLAPSED_W, 64.0);
    assert_eq!(size::TOPBAR_H, 46.0);
    assert_eq!(size::SHEET_RADIUS, 16.0);
    assert_eq!(size::CONTENT_PAD, (24.0, 32.0));
    assert_eq!(
        size::TRACK_RADIUS - size::TRACK_PADDING,
        size::CONTROL_RADIUS
    );
    assert_eq!(
        size::COMPACT_TRACK_RADIUS - size::TRACK_PADDING,
        size::COMPACT_CONTROL_RADIUS
    );
    assert!(sidebar_collapsed(960.0));
    assert!(!sidebar_collapsed(1240.0));

    // 2D tool allocation matrix header horizontal indent invariant:
    // outer matrix sheet padding (24px = CONTENT_PAD.0) + row card inner padding (14px) + 1px border = 39px.
    let matrix_row_card_pad_x = 14.0_f32;
    let matrix_row_card_border = 1.0_f32;
    assert_eq!(
        size::CONTENT_PAD.0 + matrix_row_card_pad_x + matrix_row_card_border,
        39.0
    );

    // Render wide (expanded sidebar) vs narrow (collapsed icon rail) in CPUI Offscreen.
    let fonts = build_font_set(None, None);
    let palette = Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
    let theme = palette_to_cpui_theme(&palette, true);

    let mut wide_view = ShellView::new(PageId::Skills, ThemeMode::Light, false)
        .with_preview_live()
        .with_preview_appearance(
            ThemePreset::GraphiteLight,
            AppearanceMode::Light,
            AccentPreset::Graphite,
            true,
        );
    let mut wide_target = Offscreen::with_fonts(1240.0, 800.0, 1.0, &fonts).expect("wide");
    let mut wide_ctx = Context::new(theme);
    wide_ctx.set_locale(Locale::zh_cn());
    wide_ctx.frame(&mut wide_target, &mut wide_view);
    wide_ctx.frame(&mut wide_target, &mut wide_view);
    assert!(pixel_stats(wide_target.snapshot()).1 > 5_000);

    let mut narrow_view = ShellView::new(PageId::Skills, ThemeMode::Light, false)
        .with_preview_live()
        .with_preview_appearance(
            ThemePreset::GraphiteLight,
            AppearanceMode::Light,
            AccentPreset::Graphite,
            true,
        );
    let mut narrow_target = Offscreen::with_fonts(960.0, 640.0, 1.0, &fonts).expect("narrow");
    let mut narrow_ctx = Context::new(theme);
    narrow_ctx.set_locale(Locale::zh_cn());
    narrow_ctx.frame(&mut narrow_target, &mut narrow_view);
    narrow_ctx.frame(&mut narrow_target, &mut narrow_view);
    assert!(pixel_stats(narrow_target.snapshot()).1 > 5_000);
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
fn tray_geometry_placement_and_offscreen_renders_align_across_dpi_and_platforms() {
    // 1. Windows bottom taskbar near right edge across 1.0x / 1.5x / 2.0x DPI.
    for scale in [1.0_f32, 1.5, 2.0] {
        let work_area = RectF::new(0.0, 0.0, 1920.0 / scale, 1040.0 / scale);
        let anchor = TrayAnchor {
            anchor_rect: RectF::new(work_area.right() - 48.0, work_area.bottom(), 24.0, 40.0),
            work_area,
            edge: PopoverAnchorEdge::Bottom,
            scale_factor: scale,
            display_id_raw: Some(1),
        };

        let pop_h = fixed_popover_height(1.0);
        assert_eq!(pop_h, POPOVER_FIXED_HEIGHT);
        let pop = compute_popover_placement(&anchor, pop_h);
        assert_eq!(pop.bounds.width, POPOVER_WIDTH);
        assert_eq!(pop.bounds.height, POPOVER_FIXED_HEIGHT);
        assert!(pop.bounds.x >= work_area.x + POPOVER_SCREEN_MARGIN - 0.5);
        assert!(pop.bounds.right() <= work_area.right() - POPOVER_SCREEN_MARGIN + 0.5);
        assert!(pop.bounds.bottom() <= work_area.bottom() + 0.5);

        let phys = logical_rect_to_physical(pop.bounds, scale);
        let roundtrip = physical_rect_to_logical(
            (
                f64::from(phys.0),
                f64::from(phys.1),
                f64::from(phys.2),
                f64::from(phys.3),
            ),
            scale,
        );
        assert!((roundtrip.width - pop.bounds.width).abs() <= 1.0);
        assert!((roundtrip.height - pop.bounds.height).abs() <= 1.0);

        let menu_h = desired_quick_menu_height(1.0);
        assert_eq!(menu_h, 252.0);
        let menu = compute_quick_menu_placement(&anchor, menu_h);
        assert_eq!(menu.bounds.width, QUICK_MENU_WIDTH);
        assert_eq!(menu.bounds.height, 252.0);
        assert!(menu.bounds.right() <= work_area.right() - POPOVER_SCREEN_MARGIN + 0.5);
    }

    // 2. macOS top menu bar Retina anchor.
    let mac_work = RectF::new(0.0, 25.0, 1512.0, 957.0);
    let mac_anchor = TrayAnchor {
        anchor_rect: RectF::new(1240.0, 0.0, 26.0, 25.0),
        work_area: mac_work,
        edge: PopoverAnchorEdge::Top,
        scale_factor: 2.0,
        display_id_raw: Some(2),
    };
    let mac_pop = compute_popover_placement(&mac_anchor, fixed_popover_height(1.0));
    assert_eq!(mac_pop.edge, PopoverAnchorEdge::Top);
    assert!(mac_pop.bounds.y >= mac_work.y);

    // 3. Glass backdrop contracts for translucent themes.
    let sakura = Palette::resolve(ThemePreset::SakuraGlass, AccentPreset::Graphite, false);
    let obsidian = Palette::resolve(ThemePreset::FrostedObsidian, AccentPreset::Graphite, true);
    assert_eq!(
        popover_backdrop_for_os(&sakura, true),
        WindowBackdrop::Transparent
    );
    assert_eq!(
        popover_backdrop_for_os(&obsidian, true),
        WindowBackdrop::Transparent
    );
    assert_eq!(
        popover_backdrop_for_os(&sakura, false),
        WindowBackdrop::Blurred
    );
    assert_eq!(
        popover_backdrop_for_os(&obsidian, false),
        WindowBackdrop::MicaAlt
    );

    // 4. Transparent Offscreen rendering + PNG validation for both tray windows.
    let fonts = build_font_set(None, None);
    let prefs = DesktopPrefs {
        theme_preset: ThemePreset::SakuraGlass,
        appearance_mode: AppearanceMode::Light,
        reduce_motion: true,
        ..DesktopPrefs::default()
    };
    let mut pop_view = TrayPopoverView::new(
        TrayStore::new(TraySnapshot::demo()),
        prefs.clone(),
        PopoverAnchorEdge::Bottom,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    );
    pop_view.set_tab(PopoverTab::Usage);
    let mut pop_app = PopoverApp(pop_view);
    let mut pop_target = Offscreen::with_fonts(POPOVER_WIDTH, POPOVER_FIXED_HEIGHT, 1.0, &fonts)
        .expect("popover")
        .transparent(true);
    let mut pop_ctx = Context::new(palette_to_cpui_theme(&sakura, true));
    pop_ctx.frame(&mut pop_target, &mut pop_app);
    pop_ctx.frame(&mut pop_target, &mut pop_app);
    let pop_png = encode_png(pop_target.snapshot(), true);
    assert!(pop_png.starts_with(b"\x89PNG\r\n\x1a\n") && pop_png.len() > 256);

    let mut menu_app = MenuApp(TrayMenuView::new(
        TrayStore::new(TraySnapshot::demo()),
        prefs,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    ));
    let mut menu_target = Offscreen::with_fonts(QUICK_MENU_WIDTH, 252.0, 1.0, &fonts)
        .expect("menu")
        .transparent(true);
    let mut menu_ctx = Context::new(palette_to_cpui_theme(&sakura, true));
    menu_ctx.frame(&mut menu_target, &mut menu_app);
    menu_ctx.frame(&mut menu_target, &mut menu_app);
    let menu_png = encode_png(menu_target.snapshot(), true);
    assert!(menu_png.starts_with(b"\x89PNG\r\n\x1a\n") && menu_png.len() > 256);
}

#[core::prelude::v1::test]
fn appearance_dynamic_font_switch_changes_rendered_pixels_without_recreating_renderer() {
    use zenpie_desktop::tokens::fonts::FontScheme;

    let fonts = build_font_set(None, None);
    let palette = Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
    let theme = palette_to_cpui_theme(&palette, true);

    let mut target = Offscreen::with_fonts(1560.0, 960.0, 1.0, &fonts).expect("offscreen");
    let mut ctx = Context::new(theme);
    ctx.set_locale(Locale::zh_cn());

    // Frame 1: System Default
    let mut default_view = ShellView::new(
        PageId::Settings(SettingsSection::Appearance),
        ThemeMode::Light,
        false,
    )
    .with_preview_live()
    .with_preview_appearance(
        ThemePreset::GraphiteLight,
        AppearanceMode::Light,
        AccentPreset::Graphite,
        true,
    );
    ctx.frame(&mut target, &mut default_view);
    ctx.frame(&mut target, &mut default_view);
    let default_pixels = target.snapshot().pixels.clone();

    // Frame 2: Switch dynamically on the SAME Offscreen renderer (no renderer recreation!)
    let mut cjk_view = ShellView::new(
        PageId::Settings(SettingsSection::Appearance),
        ThemeMode::Light,
        false,
    )
    .with_preview_live()
    .with_preview_appearance(
        ThemePreset::GraphiteLight,
        AppearanceMode::Light,
        AccentPreset::Graphite,
        true,
    )
    .with_preview_fonts(
        FontScheme::CjkModern.ui_font().map(str::to_string),
        FontScheme::CjkModern.mono_font().map(str::to_string),
    );
    ctx.frame(&mut target, &mut cjk_view);
    ctx.frame(&mut target, &mut cjk_view);
    let cjk_pixels = target.snapshot().pixels.clone();

    assert_ne!(
        default_pixels, cjk_pixels,
        "switching between SystemDefault and CjkModern must visibly re-render using the same CPUI renderer"
    );
}
