pub use super::hub_drawer::open_external_url;
pub use crate::federation::{normalize_http_url, zone_label as network_zone_text};
use crate::tokens::Palette;
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{c_alpha, mono_text};
use cpui::Ui;

pub const DEFAULT_PROXY_TEST_URL: &str = "https://api.github.com";
pub const ZENPIE_HOMEPAGE_URL: &str = "https://zenappdev.com/";

pub fn truncating_mono_chip(ui: &mut Ui<'_>, p: &Palette, text: impl std::fmt::Display) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    ui.row()
        .min_w(0.0)
        .px(8.0)
        .py(2.0)
        .rounded(6.0)
        .bg(c_alpha(p.surface_container_high, bg_alpha))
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

pub mod about_notes;
pub mod gateway;
pub mod gateway_quickstart_cards;
pub mod keys_zones;
pub mod network;
pub mod network_routing;
pub mod remote_peers;
pub mod sheets_keys;
pub mod sync;
pub use gateway::GatewayTab;
