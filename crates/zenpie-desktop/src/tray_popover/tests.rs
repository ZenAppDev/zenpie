use std::sync::Arc;

use cpui::{App, Context, Offscreen, Theme, Ui};

use crate::prefs::DesktopPrefs;
use crate::tokens::{AccentPreset, Palette, ThemePreset, WindowBackdrop};
use crate::tray::{
    OpenButtonPlacement, POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT,
    POPOVER_WIDTH, PopoverAnchorEdge, QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT,
    QUICK_MENU_WIDTH, TraySnapshot, TrayStore, open_button_placement,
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
fn cpui_tray_popover_and_quick_menu_render_offscreen() {
    let store = TrayStore::new(TraySnapshot::demo());
    let prefs = DesktopPrefs::default();

    let mut pop_app = PopoverApp(TrayPopoverView::new(
        store.clone(),
        prefs.clone(),
        PopoverAnchorEdge::Bottom,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    ));
    let mut pop_target =
        Offscreen::new(POPOVER_WIDTH, fixed_popover_height(1.0), 1.0).expect("popover offscreen");
    let mut pop_ctx = Context::new(Theme::light());
    pop_ctx.frame(&mut pop_target, &mut pop_app);
    assert!(!pop_target.snapshot().pixels.is_empty());

    let mut menu_app = MenuApp(TrayMenuView::new(
        store,
        prefs,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    ));
    let mut menu_target =
        Offscreen::new(QUICK_MENU_WIDTH, desired_quick_menu_height(1.0), 1.0)
            .expect("menu offscreen");
    let mut menu_ctx = Context::new(Theme::light());
    menu_ctx.frame(&mut menu_target, &mut menu_app);
    assert!(!menu_target.snapshot().pixels.is_empty());
}
