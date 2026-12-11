//! Phase 0 CPUI compile stub for Settings (`设置`) & Gateway Bridge (`网关与兼容`).
//!
//! Dispatches `SettingsSection::Appearance` directly to the complete CPUI appearance panel in
//! `ui/theme_sync.rs`, and provides clean live summaries for the remaining sections.
//! Phase 1 (`cpui-settings-remote`) will restore the full 1:1 settings forms from
//! `git show main:crates/zenpie-desktop/src/ui/settings.rs`.

mod gateway;
mod general_storage;
mod keys_zones;
mod network;
mod remote_peers;
mod sheets_keys;
mod sheets_sync;
mod sync_card;
#[cfg(test)]
mod tests;

use cpui::Ui;
use cpui_icons::IconName;

use crate::session::Command;
use crate::shell::SettingsSection;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, padded_page, page_header_bar, tonal_section};
use crate::ui::protocol::ProtocolSnippetsView;

impl ShellView {
    /// Render the Gateway & Protocol Bridge page (`网关与兼容`).
    pub(super) fn live_gateway_bridge(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let base_url = self
            .live
            .as_ref()
            .map(|l| l.local_inference_url.clone())
            .unwrap_or_else(|| "http://127.0.0.1:3625".into());
        let mut refresh = false;

        padded_page(ui).children(|ui| {
            page_header_bar(
                ui,
                &p,
                "网关与兼容",
                Some("统一推理入口、4×4 接口格式自动互转矩阵与访问凭证"),
                |ui| {
                    if ui.button("刷新").icon(IconName::Refresh).clicked() {
                        refresh = true;
                    }
                },
            );

            self.render_protocol_matrix_card(ui);
            ProtocolSnippetsView::render(ui, &p, &base_url);
            self.render_settings_gateway_stub(ui);
            self.render_settings_keys_zones_stub(ui);
        });

        if refresh && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RefreshWorkspaceServers);
        }
    }

    /// Render a Settings sub-page (`Appearance`, `Network`, `General`, `Sync`, or `Storage`).
    pub(super) fn live_settings_section(&mut self, ui: &mut Ui<'_>, section: SettingsSection) {
        if section == SettingsSection::Appearance {
            self.live_appearance_settings(ui);
            return;
        }
        let p = self.palette;
        let mut refresh = false;

        padded_page(ui).children(|ui| {
            page_header_bar(
                ui,
                &p,
                section.label(),
                Some("管理本地网关设置、网络代理、多设备同步与存储更新"),
                |ui| {
                    if ui.button("刷新").icon(IconName::Refresh).clicked() {
                        refresh = true;
                    }
                },
            );

            if self.live.is_none() {
                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地网关…");
                });
                return;
            }

            match section {
                SettingsSection::Appearance => {}
                SettingsSection::Network => self.render_settings_network_stub(ui),
                SettingsSection::General => self.render_settings_general_stub(ui),
                SettingsSection::Sync => {
                    self.render_settings_sync_stub(ui);
                    self.render_settings_remote_peers_stub(ui);
                }
                SettingsSection::Storage => self.render_settings_storage_stub(ui),
            }
        });

        if refresh && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RefreshWorkspaceServers);
        }
    }
}
