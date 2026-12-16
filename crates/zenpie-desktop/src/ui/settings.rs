//! Local service & keys page (`PageId::Gateway`) and Settings sub-pages:
//! - `gateway`: local service status, listen addresses, quick-start code snippets, middleware pipeline.
//! - `keys_zones` & `sheets_keys`: AI call keys, admin keys, and network range rules.
//! - `network`: multi-proxy gateway table, scope routing, live connectivity test, and confirmed save.
//! - `general_storage`: autostart, tray behavior, CLI PATH installation, Windows shortcuts, and local service control.
//! - `about` & `about_notes`: version info, software updates & release notes preview, bundled
//!   current-version changelog, project links, and contributors.
//! - `sync` (`sync/*`), `remote_peers` & `remote_ops`: multi-device config sync, offline
//!   backup/migration, conflict resolution drawer, remote server connections, and server ops CLI guide.

mod about;
mod about_notes;
#[cfg(test)]
mod about_tests;
mod gateway;
mod gateway_pipeline;
mod gateway_quickstart;
mod gateway_quickstart_cards;
#[cfg(test)]
mod gateway_tests;
mod general_storage;
#[cfg(test)]
mod general_tests;
mod keys_zones;
mod network;
mod network_routing;
mod remote_ops;
mod remote_peers;
mod sheets_keys;
mod sync;
#[cfg(test)]
mod tests;

use cpui::Ui;
use cpui_icons::IconName;

pub(super) use crate::federation::{normalize_http_url, zone_label as network_zone_text};
pub(in crate::ui) use gateway::GatewayTab;

use crate::shell::SettingsSection;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, label, mono_text, padded_page, page_header_bar, scroll_column, tonal_section,
};

const DEFAULT_PROXY_TEST_URL: &str = "https://api.github.com";
const ZENPIE_HOMEPAGE_URL: &str = "https://zenappdev.com/";

pub(super) fn truncating_mono_chip(ui: &mut Ui<'_>, p: &Palette, text: impl std::fmt::Display) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    ui.row()
        .min_w(0.0)
        .px(8.0)
        .py(2.0)
        .rounded(6.0)
        .bg(c_alpha(p.surface_container_high, bg_alpha))
        .items_center()
        .children(|ui| {
            mono_text(ui, p.text_secondary, text).selectable();
        });
}

pub(super) fn friendly_proxy_source(source: &str) -> String {
    let trimmed = source.trim();
    if let Some(rest) = trimmed.strip_prefix("profile:") {
        let id = rest.trim();
        if !id.is_empty() {
            return format!("代理网关（{id}）");
        }
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "direct" => "直连网络".into(),
        "custom" => "自定义代理".into(),
        "env" => "环境变量代理".into(),
        "windows-wininet" => "Windows 系统代理".into(),
        "macos-scutil" => "macOS 系统代理".into(),
        "fallback" => "配置文件默认代理".into(),
        "none" => "无代理（直连）".into(),
        _ => "系统默认".into(),
    }
}

pub(super) fn truncate_preview(raw: &str, max_lines: usize, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = trimmed.lines().take(max_lines).collect();
    let more_lines = trimmed.lines().count() > max_lines;
    let mut joined = lines.join("\n");
    let more_chars = joined.chars().count() > max_chars;
    if more_chars {
        joined = joined.chars().take(max_chars).collect();
    }
    if more_lines || more_chars {
        joined.push_str("\n…");
    }
    joined
}

pub(super) fn split_csv(raw: &str) -> Vec<String> {
    raw.split([',', '，', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub(super) use super::hub_drawer::open_external_url;

impl ShellView {
    /// Dispatcher for 2nd-level Settings sub-pages (`Appearance` / `Network` / `General` / `Sync` / `About`).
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
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(ui, &p, section.label(), None, |_| {});
                scroll_column(ui).gap(16.0).children(|ui| {
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            });
            return;
        }

        let (title, subtitle) = match section {
            SettingsSection::General => (
                "系统与常规",
                "设置开机启动、窗口关闭行为、命令行工具与本地服务控制",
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

        padded_page(ui).gap(16.0).children(|ui| {
            page_header_bar(ui, &p, title, Some(subtitle), |_| {});
            scroll_column(ui).gap(16.0).children(|ui| {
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
            .children(|ui| {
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
