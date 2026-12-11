//! Phase 0 CPUI compile stub for `ui/usage/trace_drawer.rs`.
//!
//! Phase 1 (`cpui-overview-usage`) will restore the full trace detail drawer from
//! `git show main:crates/zenpie-desktop/src/ui/usage/trace_drawer.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, tonal_section};

impl ShellView {
    pub(super) fn render_trace_drawer_stub(&self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let Some(trace_id) = live.selected_trace_id.as_deref() else {
            return;
        };
        let p = self.palette;
        tonal_section(ui, &p).children(|ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_primary,
                format!("已选请求链路：{trace_id}"),
            );
        });
    }
}
