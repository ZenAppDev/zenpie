//! Phase 0 CPUI offscreen visual smoke test across core desktop pages and themes.
//!
//! Phase 1 workers will expand page-specific CPUI offscreen visual assertions here.

use cpui::{Context, Offscreen, Theme};
use zenpie_desktop::shell::{PageId, SettingsSection};
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

#[core::prelude::v1::test]
fn core_shell_pages_render_cleanly_in_cpui_offscreen() {
    for (page, mode) in [
        (PageId::Overview, ThemeMode::Light),
        (PageId::Agents, ThemeMode::Dark),
        (PageId::Providers, ThemeMode::Light),
        (PageId::Routing, ThemeMode::Dark),
        (PageId::Gateway, ThemeMode::Light),
        (PageId::Usage, ThemeMode::Dark),
        (PageId::Requests, ThemeMode::Light),
        (PageId::Logs, ThemeMode::Dark),
        (PageId::Plugins, ThemeMode::Light),
        (PageId::Settings(SettingsSection::Appearance), ThemeMode::Light),
    ] {
        let mut view = ShellView::new(page.clone(), mode, false);
        let mut target = Offscreen::new(1120.0, 720.0, 1.0).expect("offscreen");
        let theme = if mode == ThemeMode::Dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let mut ctx = Context::new(theme);
        ctx.frame(&mut target, &mut view);
        assert!(!target.snapshot().pixels.is_empty(), "empty render for {page:?}");
    }
}
