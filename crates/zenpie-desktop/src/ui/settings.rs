//! Local service & keys page (`PageId::Gateway`) and Settings sub-pages:
//! - `gateway`: local service status, listen addresses, quick-start code snippets.
//! - `keys_zones` & `sheets_keys`: AI call keys, admin keys, and network range rules.
//! - `network`: system/custom/direct proxy mode, live connectivity test, and confirmed save.
//! - `general_storage`: autostart, tray behavior, default web search mode, Windows shortcuts,
//!   local service control, disk storage breakdown, and software updates.
//! - `sync_card`, `remote_peers`, & `sheets_sync`: multi-device Git config sync, offline
//!   snapshots, and remote server connections.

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

use gpui_kit::component::{Icon, IconName};
use zenpie_api::{NetworkZone, WebSearchMode};

pub(super) use network::NetworkSettingsView;

use super::components::{c, mono, page_header_bar, scroll_column, text};
use super::state::LiveMatrix;
use super::*;

const DEFAULT_PROXY_TEST_URL: &str = "https://api.github.com";
const ZENPIE_HOMEPAGE_URL: &str = "https://zenappdev.com/";

fn network_zone_text(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "本机",
        NetworkZone::Intranet => "局域网",
        NetworkZone::External => "公网",
        _ => crate::federation::zone_label(zone),
    }
}

fn truncating_mono_chip(p: &Palette, label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(c(p.surface_container_high()))
        .child(
            mono(p.text_secondary, label, cx)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
}

fn normalize_http_url(raw: &str) -> String {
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

fn gateway_snippet_code(tab: usize, base_url: &str) -> String {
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

fn network_mode_to_index(mode: &str) -> usize {
    match mode.trim().to_ascii_lowercase().as_str() {
        "custom" => 1,
        "direct" => 2,
        _ => 0,
    }
}

fn network_index_to_mode(idx: usize) -> &'static str {
    match idx {
        1 => "custom",
        2 => "direct",
        _ => "system",
    }
}

fn web_search_mode_to_index(mode: WebSearchMode) -> usize {
    match mode {
        WebSearchMode::Auto => 0,
        WebSearchMode::NativeOnly => 1,
        WebSearchMode::Emulate => 2,
        WebSearchMode::Off => 3,
        _ => 0,
    }
}

fn web_search_index_to_mode(idx: usize) -> WebSearchMode {
    match idx {
        1 => WebSearchMode::NativeOnly,
        2 => WebSearchMode::Emulate,
        3 => WebSearchMode::Off,
        _ => WebSearchMode::Auto,
    }
}

fn web_search_mode_description(mode: WebSearchMode) -> &'static str {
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

fn friendly_proxy_source(source: &str) -> &'static str {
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

fn truncate_preview(raw: &str, max_lines: usize, max_chars: usize) -> String {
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

fn split_csv(raw: &str) -> Vec<String> {
    raw.split([',', '，', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

impl ShellView {
    /// Dispatcher for 2nd-level Settings sub-pages (`Appearance` / `Network` / `General` / `Sync` / `Storage`).
    #[inline(never)]
    pub(super) fn live_settings_section(
        &self,
        live: &LiveMatrix,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match section {
            SettingsSection::Appearance => return self.live_appearance_settings(cx),
            SettingsSection::Network => return self.live_network_settings_page(live, cx),
            _ => {}
        }

        let p = self.palette();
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

        let mut centered = div()
            .w_full()
            .max_w(px(840.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(page_header_bar(p, title, Some(subtitle.into()), None));

        match section {
            SettingsSection::General => {
                centered = centered
                    .child(self.settings_startup_tray_card(live, cx))
                    .child(self.settings_websearch_mode_card(live, cx));
                #[cfg(target_os = "windows")]
                {
                    centered = centered.child(self.settings_windows_install_card(live, cx));
                }
                centered = centered.child(self.settings_local_service_card(live, cx));
            }
            SettingsSection::Sync => {
                centered = centered
                    .child(self.settings_sync_card(live, cx))
                    .child(self.settings_federation_card(live, cx));
            }
            SettingsSection::Storage => {
                centered = centered
                    .child(self.settings_storage_card(live, cx))
                    .child(self.settings_ota_card(live, cx));
            }
            SettingsSection::Appearance | SettingsSection::Network => {}
        }

        self.padded()
            .child(
                scroll_column(SharedString::from(format!(
                    "live-settings-{}-scroll",
                    section.as_key()
                )))
                .child(centered),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_safe_mode_banner(&self) -> AnyElement {
        let p = self.palette();
        div()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(px(15.))
                    .text_color(c(p.warn)),
            )
            .child(text(
                type_scale::SUB,
                p.warn,
                "当前本地服务正处于安全恢复模式，扩展插件已暂停加载。排查问题后点击「重启本地服务」即可恢复正常。",
            ))
            .into_any_element()
    }
}
