//! Phase 0 CPUI compile stub for `ui/settings/remote_peers.rs`.
//!
//! Phase 1 (`cpui-settings-remote`) will restore remote workspace servers & federation peers from
//! `git show main:crates/zenpie-desktop/src/ui/settings/remote_peers.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, tonal_section};

impl ShellView {
    pub(super) fn render_settings_remote_peers_stub(&self, ui: &mut Ui<'_>) {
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
                    "远程服务器与联邦节点 · {} 台工作区服务器 · {} 个上游节点",
                    live.workspace_servers.len(),
                    live.peers.len()
                ),
            );
        });
    }
}
