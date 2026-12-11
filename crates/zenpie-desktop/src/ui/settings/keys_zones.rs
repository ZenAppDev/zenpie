//! Phase 0 CPUI compile stub for `ui/settings/keys_zones.rs`.
//!
//! Phase 1 (`cpui-settings-remote`) will restore API/Admin keys & zone profile management from
//! `git show main:crates/zenpie-desktop/src/ui/settings/keys_zones.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, tonal_section};

impl ShellView {
    pub(super) fn render_settings_keys_zones_stub(&self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        tonal_section(ui, &p).children(|ui| {
            label(
                ui,
                type_scale::GROUP,
                p.text_primary,
                format!(
                    "访问密钥与安全分区 · {} 把调用密钥 · {} 把管理密钥 · {} 个分区",
                    live.api_keys.len(),
                    live.admin_keys.len(),
                    live.zone_profiles.len()
                ),
            );
            if let Some(banner) = &live.issued_key {
                let _ = (&banner.id, banner.secret.len());
                label(
                    ui,
                    type_scale::CAPTION,
                    p.ok,
                    format!("刚签发的密钥：{} ({})", banner.label, banner.kind),
                );
            }
        });
    }
}
