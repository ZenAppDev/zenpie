use cpui::{Context, Offscreen, Theme};
use zenpie_desktop::plugins::PluginSessionTap;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

pub struct TestHarness {
    pub target: Offscreen,
    pub ctx: Context,
    pub shell: ShellView,
}

impl TestHarness {
    pub fn new(size: (f32, f32), mode: ThemeMode) -> (Self, PluginSessionTap) {
        let mut shell = ShellView::new(PageId::Plugins, mode, false);
        shell.set_reduce_motion_for_test(true);
        let tap = shell.connect_plugin_test_tap();
        let target = Offscreen::new(size.0, size.1, 1.0).expect("offscreen");
        let theme = if mode == ThemeMode::Dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let ctx = Context::new(theme);
        (Self { target, ctx, shell }, tap)
    }

    pub fn draw(&mut self) {
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.shell.pump_plugin_test_tap();
    }

    pub fn click_at(&mut self, cx: f32, cy: f32) {
        self.ctx.input.pointer = Some((cx, cy));
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.ctx.input.pointer = Some((cx, cy));
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.draw();
    }

    pub fn click_bounds(&mut self, selector: &str) {
        let rect = self
            .shell
            .plugin_debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing plugin_debug_bounds for `{selector}`"));
        assert!(
            rect.w > 0.0 && rect.h > 0.0,
            "selector `{selector}` has zero size: {rect:?}"
        );
        self.click_at(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    }
}
