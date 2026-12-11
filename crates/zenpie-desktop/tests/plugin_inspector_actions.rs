//! Phase 0 CPUI offscreen smoke test for the Plugins page.
//!
//! Phase 1 (`cpui-plugins`) will restore full interactive plugin inspector action tests from
//! `git show main:crates/zenpie-desktop/tests/plugin_inspector_actions.rs`.

use cpui::{Context, Offscreen, Theme};
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

#[core::prelude::v1::test]
fn plugins_page_renders_offscreen_without_panicking() {
    let mut view = ShellView::new(PageId::Plugins, ThemeMode::Light, false);
    let mut target = Offscreen::new(1120.0, 720.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut target, &mut view);
    assert!(!target.snapshot().pixels.is_empty());
}
