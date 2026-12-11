//! Phase 0 CPUI compile stub for `ui/settings/gateway.rs`.
//!
//! Phase 1 (`cpui-settings-remote`) will restore the full gateway & middleware pipeline card from
//! `git show main:crates/zenpie-desktop/src/ui/settings/gateway.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, tonal_section};
use crate::ui::state::pipeline_status_to_config;

impl ShellView {
    pub(super) fn render_settings_gateway_stub(&self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        let cfg = pipeline_status_to_config(&live.pipeline);
        tonal_section(ui, &p).children(|ui| {
            label(
                ui,
                type_scale::GROUP,
                p.text_primary,
                format!(
                    "网关中间件管线（{} 个中间件，{} 个观察器）",
                    cfg.middlewares.len(),
                    cfg.observers.len()
                ),
            );
            label(
                ui,
                type_scale::CAPTION,
                p.text_secondary,
                format!("协议引擎版本代次：{:?}", live.protocol.generation),
            );
        });
    }
}
