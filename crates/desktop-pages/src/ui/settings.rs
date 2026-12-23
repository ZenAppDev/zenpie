use crate::ui::components::ContainerDynExt;
pub use desktop_widgets::ui::settings::*;

mod about;
mod gateway;
mod gateway_pipeline;
mod gateway_quickstart;
mod general_storage;
mod keys_zones;
mod network;
mod remote_ops;
mod remote_peers;
mod sync;

pub(super) use super::hub_drawer::open_external_url;
pub(super) use crate::federation::{normalize_http_url, zone_label as network_zone_text};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, filter_chip, hairline_h, label, padded_page, page_header_bar, scroll_column,
    tonal_section,
};
use cpui::Ui;
use cpui_icons::IconName;
pub(in crate::ui) use gateway::GatewayTab;

impl ShellView {
    pub(in crate::ui) fn render_settings_tab_bar(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let is_remote = self.is_remote_workspace();
        let tabs: [(PageId, &str); 7] = [
            (PageId::Settings(SettingsSection::General), "系统与常规"),
            (PageId::Settings(SettingsSection::Appearance), "外观与字体"),
            (PageId::Settings(SettingsSection::Network), "网络与代理"),
            (PageId::Settings(SettingsSection::Sync), "备份与同步"),
            (
                PageId::Settings(SettingsSection::RemoteServers),
                "远程服务器",
            ),
            (PageId::Logs, "日志与存储"),
            (PageId::Settings(SettingsSection::About), "关于"),
        ];
        let mut next_page: Option<PageId> = None;

        ui.column().w_fill().bg(c(p.canvas)).show(|ui| {
            ui.row()
                .w_fill()
                .px(size::CONTENT_PAD.1)
                .py(12.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .show(|ui| {
                    for (target, title) in tabs {
                        let disabled = is_remote && target.is_local_only();
                        let active = !disabled && self.page == target;
                        if disabled {
                            ui.row()
                                .h(30.0)
                                .px(12.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(p.surface_container))
                                .opacity(0.5)
                                .items_center()
                                .gap(4.0)
                                .show(|ui| {
                                    ui.icon(IconName::Lock)
                                        .size(11.0)
                                        .text_color(c(p.text_tertiary));
                                    label(ui, type_scale::SUB, p.text_tertiary, title);
                                });
                        } else if filter_chip(ui, &p, title, active).clicked() && !active {
                            next_page = Some(target);
                        }
                    }
                });
            hairline_h(ui, &p);
        });

        if let Some(page) = next_page {
            self.goto(page);
        }
    }

    pub(super) fn live_settings_section(&mut self, ui: &mut Ui<'_>, section: SettingsSection) {
        match section {
            SettingsSection::Appearance => {
                self.live_appearance_settings(ui);
                return;
            }
            SettingsSection::Network => {
                self.live_network_settings_page(ui);
                return;
            }
            SettingsSection::About => {
                self.live_about_settings_page(ui);
                return;
            }
            _ => {}
        }

        let p = self.palette;
        if self.live.is_none() {
            padded_page(ui).gap(16.0).show(|ui| {
                page_header_bar(ui, &p, section.label(), None, |_| {});
                scroll_column(ui).gap(16.0).show(|ui| {
                    tonal_section(ui, &p).p(20.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            });
            return;
        }

        let (title, subtitle) = match section {
            SettingsSection::General => (
                "系统与常规",
                "设置开机自启托盘、关闭界面行为、命令行工具与本地服务控制",
            ),
            SettingsSection::Sync => (
                "备份与同步",
                "通过同步插件或离线快照在多台设备间备份并同步配置",
            ),
            SettingsSection::RemoteServers => (
                "远程服务器",
                "连接云服务器或局域网中的 ZenPie 远程实例，或配置上游转发节点",
            ),
            SettingsSection::Appearance | SettingsSection::Network | SettingsSection::About => {
                ("设置", "")
            }
        };

        if section == SettingsSection::Sync {
            self.live_sync_settings_page(ui, title, subtitle);
            return;
        }
        if section == SettingsSection::RemoteServers {
            self.live_remote_servers_settings_page(ui, title, subtitle);
            return;
        }

        padded_page(ui).gap(16.0).show(|ui| {
            page_header_bar(ui, &p, title, Some(subtitle), |_| {});
            scroll_column(ui).gap(16.0).show(|ui| {
                if section == SettingsSection::General {
                    self.settings_startup_tray_card(ui);
                    self.settings_cli_install_card(ui);
                    #[cfg(target_os = "windows")]
                    self.settings_windows_install_card(ui);
                    self.settings_local_service_card(ui);
                }
            });
        });
    }

    pub(super) fn settings_safe_mode_banner(&self, ui: &mut Ui<'_>) {
        let p = self.palette;
        ui.row()
            .w_fill()
            .px(12.0)
            .py(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c_alpha(p.warn, if p.is_dark() { 0.14 } else { 0.08 }))
            .items_center()
            .gap(8.0)
            .show(|ui| {
                ui.icon(IconName::Warning).size(15.0).text_color(c(p.warn));
                label(
                    ui,
                    type_scale::SUB,
                    p.warn,
                    "当前本地服务正处于安全恢复模式，扩展插件已暂停加载。排查问题后点击「重启本地服务」即可恢复正常。",
                )
                .w_fill();
            });
    }
}
