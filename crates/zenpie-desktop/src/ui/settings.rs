//! Local service & keys page (`PageId::Gateway`) and Settings sub-pages:
//! - `gateway`: local service status, listen addresses, quick-start code snippets, middleware pipeline.
//! - `keys_zones` & `sheets_keys`: AI call keys, admin keys, and network range rules.
//! - `network`: system/custom/direct proxy mode, live connectivity test, and confirmed save.
//! - `general_storage`: autostart, tray behavior, default web search mode, Windows shortcuts,
//!   local service control, disk storage breakdown, and software updates.
//! - `sync_card`, `remote_peers`, & `sheets_sync`: multi-device Git config sync, offline
//!   snapshots, conflict resolution modal, and remote server connections.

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
use zenpie_api::{NetworkZone, WebSearchMode};

use crate::shell::SettingsSection;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, label, mono_text, padded_page, page_header_bar, scroll_column, tonal_section,
};

const DEFAULT_PROXY_TEST_URL: &str = "https://api.github.com";
const ZENPIE_HOMEPAGE_URL: &str = "https://zenappdev.com/";

pub(super) fn network_zone_text(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "本机",
        NetworkZone::Intranet => "局域网",
        NetworkZone::External => "公网",
        _ => crate::federation::zone_label(zone),
    }
}

pub(super) fn truncating_mono_chip(ui: &mut Ui<'_>, p: &Palette, text: impl std::fmt::Display) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    ui.row()
        .px(8.0)
        .py(2.0)
        .rounded(6.0)
        .bg(c_alpha(p.surface_container_high, bg_alpha))
        .items_center()
        .children(|ui| {
            mono_text(ui, p.text_secondary, text).truncate();
        });
}

pub(super) fn normalize_http_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "http://127.0.0.1:3625".into();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.trim_end_matches('/').to_string()
    } else {
        format!("http://{}", trimmed.trim_end_matches('/'))
    }
}

pub(super) fn gateway_snippet_code(tab: usize, base_url: &str) -> String {
    match tab {
        0 => format!(
            "from openai import OpenAI\n\nclient = OpenAI(\n    base_url=\"{base_url}/v1\",\n    api_key=\"YOUR_ZENPIE_API_KEY\",\n)\n\nresp = client.chat.completions.create(\n    model=\"claude-sonnet-4-5\",\n    messages=[{{\"role\": \"user\", \"content\": \"你好\"}}],\n)\nprint(resp.choices[0].message.content)"
        ),
        1 => format!(
            "import anthropic\n\nclient = anthropic.Anthropic(\n    base_url=\"{base_url}\",\n    api_key=\"YOUR_ZENPIE_API_KEY\",\n)\n\nmsg = client.messages.create(\n    model=\"claude-sonnet-4-5\",\n    max_tokens=1024,\n    messages=[{{\"role\": \"user\", \"content\": \"你好\"}}],\n)\nprint(msg.content[0].text)"
        ),
        2 => format!(
            "curl {base_url}/v1/chat/completions \\\n  -H \"Authorization: Bearer YOUR_ZENPIE_API_KEY\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{{\n    \"model\": \"claude-sonnet-4-5\",\n    \"messages\": [{{\"role\": \"user\", \"content\": \"你好\"}}]\n  }}'"
        ),
        3 => format!(
            "from openai import OpenAI\n\nclient = OpenAI(\n    base_url=\"{base_url}/v1\",\n    api_key=\"YOUR_ZENPIE_API_KEY\",\n)\n\nresp = client.responses.create(\n    model=\"claude-sonnet-4-5\",\n    input=\"你好\",\n)\nprint(resp.output_text)"
        ),
        _ => format!(
            "curl \"{base_url}/v1beta/models/claude-sonnet-4-5:generateContent\" \\\n  -H \"x-goog-api-key: YOUR_ZENPIE_API_KEY\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{{\n    \"contents\": [{{\"role\": \"user\", \"parts\": [{{\"text\": \"你好\"}}]}}]\n  }}'"
        ),
    }
}

pub(super) fn network_mode_to_index(mode: &str) -> usize {
    match mode.trim().to_ascii_lowercase().as_str() {
        "custom" => 1,
        "direct" => 2,
        _ => 0,
    }
}

pub(super) fn network_index_to_mode(idx: usize) -> &'static str {
    match idx {
        1 => "custom",
        2 => "direct",
        _ => "system",
    }
}

pub(super) fn web_search_mode_to_index(mode: WebSearchMode) -> usize {
    match mode {
        WebSearchMode::Auto => 0,
        WebSearchMode::NativeOnly => 1,
        WebSearchMode::Emulate => 2,
        WebSearchMode::Off => 3,
        _ => 0,
    }
}

pub(super) fn web_search_index_to_mode(idx: usize) -> WebSearchMode {
    match idx {
        1 => WebSearchMode::NativeOnly,
        2 => WebSearchMode::Emulate,
        3 => WebSearchMode::Off,
        _ => WebSearchMode::Auto,
    }
}

pub(super) fn web_search_mode_description(mode: WebSearchMode) -> &'static str {
    match mode {
        WebSearchMode::Auto => {
            "优先使用模型自带的联网搜索；当前模型不支持时，自动改用 MCP 搜索工具完成搜索（默认）"
        }
        WebSearchMode::NativeOnly => "仅使用目标模型自带的联网搜索能力，不调用外部搜索工具",
        WebSearchMode::Emulate => "统一使用 MCP 搜索工具配置的搜索引擎执行联网搜索",
        WebSearchMode::Off => "关闭联网搜索处理，忽略客户端发来的联网搜索请求",
        _ => "优先使用模型自带的联网搜索；不支持时自动改用 MCP 搜索工具完成搜索",
    }
}

pub(super) fn friendly_proxy_source(source: &str) -> &'static str {
    match source.trim().to_ascii_lowercase().as_str() {
        "direct" => "直连网络",
        "custom" => "自定义代理",
        "env" => "环境变量代理",
        "windows-wininet" => "Windows 系统代理",
        "macos-scutil" => "macOS 系统代理",
        "fallback" => "配置文件默认代理",
        "none" => "无代理（直连）",
        _ => "系统默认",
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

/// 在系统默认浏览器中打开外部链接（纯安全 Rust，跨平台）。
pub(super) fn open_external_url(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(url).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Centered scrolling wrapper for Settings & Gateway pages (`max_w` centered cleanly).
pub(super) fn centered_settings_scroll(
    ui: &mut Ui<'_>,
    max_w: f32,
    gap: f32,
    f: impl FnOnce(&mut Ui<'_>),
) {
    padded_page(ui).children(|ui| {
        scroll_column(ui).children(|ui| {
            ui.column().w_fill().items_center().children(|ui| {
                ui.column().w_fill().max_w(max_w).gap(gap).children(f);
            });
        });
    });
}

impl ShellView {
    /// Dispatcher for 2nd-level Settings sub-pages (`Appearance` / `Network` / `General` / `Sync` / `Storage`).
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
            _ => {}
        }

        let p = self.palette;
        if self.live.is_none() {
            centered_settings_scroll(ui, 840.0, 20.0, |ui| {
                page_header_bar(ui, &p, section.label(), None, |_| {});
                tonal_section(ui, &p).p(20.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
            return;
        }

        let (title, subtitle) = match section {
            SettingsSection::General => (
                "常规与托盘",
                "设置开机启动、窗口关闭行为、联网搜索方式与本机快捷方式",
            ),
            SettingsSection::Sync => (
                "多设备同步",
                "通过私有 Git 仓库在多台个人电脑间同步配置，并连接远程服务器",
            ),
            SettingsSection::Storage => (
                "存储与更新",
                "查看本地数据占用、打开日志文件夹并检查软件版本更新",
            ),
            SettingsSection::Appearance | SettingsSection::Network => ("设置", ""),
        };

        if section == SettingsSection::Sync {
            self.live_sync_settings_page(ui, title, subtitle);
            return;
        }

        centered_settings_scroll(ui, 840.0, 20.0, |ui| {
            page_header_bar(ui, &p, title, Some(subtitle), |_| {});
            match section {
                SettingsSection::General => {
                    self.settings_startup_tray_card(ui);
                    self.settings_websearch_mode_card(ui);
                    #[cfg(target_os = "windows")]
                    self.settings_windows_install_card(ui);
                    self.settings_local_service_card(ui);
                }
                SettingsSection::Storage => {
                    self.settings_storage_card(ui);
                    self.settings_ota_card(ui);
                }
                SettingsSection::Appearance | SettingsSection::Network | SettingsSection::Sync => {}
            }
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
