//! Phase 0 CPUI compile stub for `ui/settings/sync_card.rs`.
//!
//! Phase 1 (`cpui-settings-remote`) will restore the full multi-device Git sync card from
//! `git show main:crates/zenpie-desktop/src/ui/settings/sync_card.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, tonal_section};
use crate::ui::state::format_synced_ago;

impl ShellView {
    pub(super) fn render_settings_sync_stub(&self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        tonal_section(ui, &p).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "多设备加密同步");
            if let Some(sync) = &live.sync {
                let ago = format_synced_ago(sync.last_synced_at);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("已启用：{} · 最近同步：{ago}", sync.enabled),
                );
            }
            if let Some(key) = &live.generated_sync_key {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.accent_text(),
                    format!("已生成同步密钥（长度 {}）", key.len()),
                );
            }
        });
    }
}
