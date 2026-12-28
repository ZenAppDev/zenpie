mod about;
pub(crate) mod gateway;
pub use crate::model::viewmodels::about_notes;
mod gateway_pipeline;
mod gateway_quickstart;
pub(crate) mod gateway_quickstart_cards;
mod general_storage;
pub(crate) mod keys_zones;
pub(crate) mod network;
pub(crate) mod network_routing;
mod remote_ops;
pub(crate) mod remote_peers;
pub(crate) mod sheets_keys;
pub(crate) mod sync;

pub use crate::model::federation::{normalize_http_url, zone_label as network_zone_text};
use crate::model::tokens::Palette;
pub use crate::model::util::open_external_url;
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{c, mono_text};
use cpui::Ui;

pub const DEFAULT_PROXY_TEST_URL: &str = "https://api.github.com";
pub const ZENPIE_HOMEPAGE_URL: &str = "https://zenappdev.com/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConfirmDeleteClick {
    None,
    Request,
    Confirm,
    Cancel,
}

pub(super) fn settings_delete_confirm_btns(
    ui: &mut Ui<'_>,
    confirming: bool,
    del_label: &str,
    confirm_label: &str,
    cancel_label: &str,
) -> ConfirmDeleteClick {
    if confirming {
        if ui.button(confirm_label).danger().clicked() {
            return ConfirmDeleteClick::Confirm;
        }
        if ui.button(cancel_label).ghost().clicked() {
            return ConfirmDeleteClick::Cancel;
        }
    } else if ui.button(del_label).danger().ghost().clicked() {
        return ConfirmDeleteClick::Request;
    }
    ConfirmDeleteClick::None
}

pub(super) fn settings_connecting_page(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    subtitle: Option<&str>,
    max_w: Option<f32>,
) {
    padded_page(ui)
        .when_some(max_w, |r, w| r.max_w(w))
        .gap(16.0)
        .show(|ui| {
            page_header_bar(ui, p, title, subtitle, |_| {});
            scroll_column(ui).gap(16.0).show(|ui| {
                tonal_section(ui, p).p(20.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
        });
}

#[inline(never)]
fn settings_form_field_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    body: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
        label(ui, type_scale::SUB, p.text_primary, title);
        body(ui);
    });
}

pub(super) fn settings_form_field(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    mut body: impl FnMut(&mut Ui<'_>),
) {
    settings_form_field_dyn(ui, p, title, &mut body);
}

#[inline(never)]
fn settings_row_split_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    desc: &str,
    trailing: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(16.0)
        .show(|ui| {
            ui.column().w_fill().min_w(200.0).gap(2.0).show(|ui| {
                label(ui, type_scale::BODY, p.text_primary, title);
                label(ui, type_scale::SUB, p.text_secondary, desc).w_fill();
            });
            trailing(ui);
        });
}

pub(super) fn settings_row_split(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    desc: &str,
    mut trailing: impl FnMut(&mut Ui<'_>),
) {
    settings_row_split_dyn(ui, p, title, desc, &mut trailing);
}

#[inline(never)]
fn settings_labeled_value_row_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    body: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(16.0)
        .show(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, title);
            body(ui);
        });
}

pub(super) fn settings_labeled_value_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    mut body: impl FnMut(&mut Ui<'_>),
) {
    settings_labeled_value_row_dyn(ui, p, title, &mut body);
}

pub fn truncating_mono_chip(ui: &mut Ui<'_>, p: &Palette, text: impl std::fmt::Display) {
    ui.row()
        .min_w(0.0)
        .px(8.0)
        .py(2.0)
        .rounded(6.0)
        .bg(c(p.surface_container_high))
        .items_center()
        .show(|ui| {
            mono_text(ui, p.text_secondary, text).selectable();
        });
}

pub fn friendly_proxy_source(source: &str) -> String {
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

pub fn truncate_preview(raw: &str, max_lines: usize, max_chars: usize) -> String {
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

pub fn split_csv(raw: &str) -> Vec<String> {
    raw.split([',', '，', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub use gateway::GatewayTab;

use crate::model::shell::SettingsSection;
use crate::model::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c_alpha, label, padded_page, page_header_bar, scroll_column, tonal_section,
};
use cpui_icons::IconName;

impl ShellView {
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
            SettingsSection::RemoteServers => {
                self.live_remote_servers_settings_page(ui);
                return;
            }
            SettingsSection::General | SettingsSection::Sync => {}
        }

        let p = self.palette;
        if self.live.is_none() {
            padded_page(ui)
                .max_w(size::SETTINGS_MAX_W)
                .gap(16.0)
                .show(|ui| {
                    page_header_bar(ui, &p, section.label(), None, |_| {});
                    scroll_column(ui).gap(16.0).show(|ui| {
                        tonal_section(ui, &p).p(20.0).show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                        });
                    });
                });
            return;
        }

        if section == SettingsSection::Sync {
            self.live_sync_settings_page(
                ui,
                "备份与同步",
                "通过同步插件或离线快照在多台设备间备份并同步配置",
            );
            return;
        }

        padded_page(ui)
            .max_w(size::SETTINGS_MAX_W)
            .gap(18.0)
            .show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "系统与常规",
                    Some("开机自启、命令行工具与本地服务运行控制"),
                    |_| {},
                );
                scroll_column(ui).gap(14.0).show(|ui| {
                    self.settings_startup_tray_card(ui);
                    self.settings_cli_install_card(ui);
                    #[cfg(target_os = "windows")]
                    self.settings_windows_shortcuts_card(ui);
                    self.settings_local_service_card(ui);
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
