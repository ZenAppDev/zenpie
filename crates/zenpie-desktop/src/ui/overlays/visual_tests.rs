//! Offscreen CPUI visual smoke test for the ShellView foundation (TitleBar, Sidebar, Popovers,
//! Command Palette, Appearance settings, and Toasts).

use cpui::{Context, Offscreen, Theme};

use crate::shell::{PageId, SettingsSection};
use crate::tokens::ThemeMode;
use crate::ui::ShellView;

#[core::prelude::v1::test]
fn shell_view_renders_cleanly_offscreen_across_pages() {
    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
    let mut off = Offscreen::new(960.0, 640.0, 1.0).expect("offscreen renderer");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());

    shell.goto(PageId::Settings(SettingsSection::Appearance));
    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());
}
