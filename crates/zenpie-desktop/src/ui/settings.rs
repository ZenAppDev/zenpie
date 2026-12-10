//! Google Material 3 Local Gateway (`本地网关与密钥`) and Settings sub-pages:
//! - `PageId::Gateway` (`live_gateway_bridge`): service status & listen addresses, access keys
//!   (create / copy / mask / revoke), quick-start code snippets (OpenAI Chat / Anthropic /
//!   curl / OpenAI Responses / Gemini), protocol translation quick sheet, and network access rules.
//! - `SettingsSection::Network` (`网络与代理`): connected mode selector (`system` / `custom` / `direct`),
//!   custom proxy fields, save & apply immediately, and live proxy connectivity testing.
//! - `SettingsSection::General` (`常规与托盘`): autostart, minimize-to-tray, global gateway
//!   WebSearch mode, Windows install & shortcut status + recreation, and local service control.
//! - `SettingsSection::Sync` (`多设备同步`): cross-device Git sync + multi-node collaboration.
//! - `SettingsSection::Storage` (`存储与更新`): disk breakdown, open logs directory, and software updates.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::Disableable;
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPeerRequest, KeySummary, NetworkConfigDto, NetworkTestResultDto, NetworkZone, NewKeyRequest,
    PeerHealth, PeerInfo, SyncConfigDto, SyncConflictItem, SyncResolutionChoice, SyncStatus,
    UpdatePeerRequest, WebSearchMode, ZoneProfile,
};
use zenpie_x::ota::UpdateState;

use super::components::{
    c, dot, mask_account, metric_text, mono, mono_chip, page_header_bar, scroll_column,
    section_heading, status_pill, subtle_pill, text, tonal_section, weight,
};
use super::motion::state_layer_hover;
use super::state::{LiveMatrix, format_bytes, format_synced_ago};
use super::*;
use crate::session::{Command, IssuedKeyBanner};

thread_local! {
    static GATEWAY_SNIPPET_TAB: Cell<usize> = const { Cell::new(0) };
}

const DEFAULT_PROXY_TEST_URL: &str = "https://api.github.com";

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
            "优先使用模型原生搜索；遇到不支持原生搜索的模型或协议时，自动交由活跃 MCP 插件模拟（默认）"
        }
        WebSearchMode::NativeOnly => {
            "仅在目标模型和协议原生支持时透传或转换搜索工具，绝不触发插件模拟"
        }
        WebSearchMode::Emulate => {
            "强制拦截原生联网搜索请求，统一交由活跃 MCP 插件配置的搜索引擎执行"
        }
        WebSearchMode::Off => "关闭网关联网搜索处理，忽略客户端发起的原生联网搜索请求",
        _ => "优先使用模型原生搜索；不支持时自动交由活跃 MCP 插件模拟",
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

impl ShellView {
    // ------------------------------------------------------------------ 1. 本地网关与密钥 (PageId::Gateway)

    /// Dedicated Google-style「本地网关与密钥」page (`PageId::Gateway`).
    #[inline(never)]
    pub(super) fn live_gateway_bridge(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let tx_api = live.tx.clone();
        let zone_profiles = live.zone_profiles.clone();
        let agents = live.agents.clone();

        let header = page_header_bar(
            p,
            "本地网关与密钥",
            Some("查看本地服务运行状态与监听地址，签发访问密钥并复制快速接入代码".into()),
            Some(
                Button::new("gateway-add-api-key")
                    .label("创建访问密钥")
                    .icon(IconName::Plus)
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_api_key_sheet(
                            window,
                            cx,
                            tx_api.clone(),
                            zone_profiles.clone(),
                            agents.clone(),
                        );
                    }))
                    .into_any_element(),
            ),
        );

        let centered = div()
            .w_full()
            .max_w(px(860.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(header)
            .child(self.gateway_status_section(live, cx))
            .child(self.settings_access_keys_card(live, cx))
            .child(self.gateway_snippets_section(live, cx))
            .child(self.settings_zone_profiles_card(live, cx));

        self.padded()
            .child(scroll_column("live-gateway-scroll").child(centered))
            .into_any_element()
    }

    #[inline(never)]
    fn gateway_status_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let (inf_addr, admin_addr, safe_mode) = match &live.overview {
            Some(ov) => (
                normalize_http_url(&ov.status.inference_addr),
                normalize_http_url(&ov.status.admin_addr),
                ov.status.safe_mode,
            ),
            None => (
                "http://127.0.0.1:3625".to_string(),
                "http://127.0.0.1:3626".to_string(),
                false,
            ),
        };
        let status_label = match live.status {
            Status::Ok => "运行中",
            Status::Warn => "运行受限",
            Status::Error => "未连接",
            Status::Idle => "连接中",
        };
        let inf_copy = inf_addr.clone();
        let admin_copy = admin_addr.clone();

        let mut section = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::Globe,
                "网关状态",
                Some(status_pill(p, live.status, status_label).into_any_element()),
            ));

        if safe_mode {
            section = section.child(self.settings_safe_mode_banner());
        }

        section = section
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "AI 推理接口地址"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "同时支持 OpenAI Chat、OpenAI Responses、Anthropic 与 Gemini 4 套格式，跨格式自动转换",
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono_chip(p, inf_addr, cx))
                            .child(
                                Button::new("gw-protocol-detail")
                                    .label("协议转换详情")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(live) = &this.live {
                                            this.open_protocol_details(live, window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("gw-copy-inf")
                                    .label("复制")
                                    .icon(IconName::Copy)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            inf_copy.clone(),
                                        ));
                                        if let Some(live) = &mut this.live {
                                            live.message = Some("已复制 AI 推理接口地址".into());
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "本机管理接口地址"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "仅用于桌面端或受信任自动化脚本管理本机配置",
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono_chip(p, admin_addr, cx))
                            .child(
                                Button::new("gw-copy-admin")
                                    .label("复制")
                                    .icon(IconName::Copy)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            admin_copy.clone(),
                                        ));
                                        if let Some(live) = &mut this.live {
                                            live.message = Some("已复制管理接口地址".into());
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "如遇到网络或插件状态异常，可随时重启本地服务",
                    ))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("gw-restart-svc")
                                    .label("重启服务")
                                    .icon(IconName::RotateCw)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RestartDaemon);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("gw-stop-svc")
                                    .label("停止服务")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ShutdownDaemon);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        section.into_any_element()
    }

    #[inline(never)]
    fn gateway_snippets_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tab = GATEWAY_SNIPPET_TAB.with(Cell::get);
        let base_url = live
            .overview
            .as_ref()
            .map(|ov| normalize_http_url(&ov.status.inference_addr))
            .unwrap_or_else(|| "http://127.0.0.1:3625".to_string());
        let code = gateway_snippet_code(tab, &base_url);
        let code_copy = code.clone();

        let tabs = self.segmented(
            "gw-snippet-tab",
            &[
                "OpenAI Chat".to_string(),
                "Anthropic".to_string(),
                "curl 示例".to_string(),
                "Responses".to_string(),
                "Gemini".to_string(),
            ],
            tab,
            |_this, idx, _, _| {
                GATEWAY_SNIPPET_TAB.with(|c| c.set(idx));
            },
            cx,
        );

        tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::SquareTerminal,
                "快速接入代码",
                Some(
                    Button::new("gw-copy-snippet")
                        .label("复制代码")
                        .icon(IconName::Copy)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(code_copy.clone()));
                            if let Some(live) = &mut this.live {
                                live.message = Some("已复制接入代码到剪贴板".into());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ))
            .child(tabs)
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "以上 4 套接口共用同一个本机网关地址与访问密钥：客户端与目标模型供应商格式不同时会自动转换。",
            ))
            .child(
                div()
                    .p(px(14.))
                    .rounded(px(10.))
                    .bg(c(p.surface_container_high()))
                    .child(mono(p.text_primary, code, cx)),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------------ 2. Settings 5 Sub-Pages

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
                "设置开机启动、窗口关闭行为、联网搜索策略与本机快捷方式",
            ),
            SettingsSection::Sync => (
                "多设备同步",
                "通过私有 Git 仓库在多台设备间同步配置，并管理协同节点",
            ),
            SettingsSection::Storage => (
                "存储与更新",
                "查看本地数据占用、打开日志文件夹并检查客户端版本更新",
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
    fn live_network_settings_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = *self.palette();
        let view = {
            let mut slot = self.network_view.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.clone()
            } else {
                let created = cx.new(|_| NetworkSettingsView::new(p, live));
                *slot = Some(created.clone());
                created
            }
        };

        view.update(cx, |v, cx| {
            if v.sync(p, live) {
                cx.notify();
            }
        });

        self.padded()
            .child(scroll_column("live-settings-network-scroll").child(view))
            .into_any_element()
    }

    // ------------------------------------------------------------------ General & Tray Sub-Page

    #[inline(never)]
    fn settings_startup_tray_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let safe_mode = live.overview.as_ref().is_some_and(|o| o.status.safe_mode);
        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::Settings2,
                "启动与托盘行为",
                None,
            ));
        if safe_mode {
            card = card.child(self.settings_safe_mode_banner());
        }
        card = card
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "开机自动启动"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "开机后静默启动本地服务并最小化到托盘",
                            )),
                    )
                    .child(
                        Switch::new("settings-autostart")
                            .checked(live.autostart)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SetAutostart(*checked));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "关闭主窗口时最小化到托盘",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "保持本地服务在后台运行，可随时从系统托盘图标重新打开主窗口",
                            )),
                    )
                    .child(
                        Switch::new("settings-close-to-tray")
                            .checked(self.close_to_tray())
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_close_to_tray(*checked, cx);
                            })),
                    ),
            );
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_websearch_mode_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let mode = live.web_search_policy.mode;
        let active_idx = web_search_mode_to_index(mode);
        let needs_mcp_hint =
            !live.mcp_enabled && matches!(mode, WebSearchMode::Auto | WebSearchMode::Emulate);

        let segmented = self.segmented(
            "settings-websearch-mode",
            &[
                "自动".to_string(),
                "仅原生".to_string(),
                "插件模拟".to_string(),
                "关闭".to_string(),
            ],
            active_idx,
            |this, idx, _, _| {
                let next_mode = web_search_index_to_mode(idx);
                if let Some(live) = &mut this.live
                    && live.web_search_policy.mode != next_mode
                {
                    live.web_search_policy.mode = next_mode;
                    let _ = live.tx.send(Command::SetWebSearchMode(next_mode));
                }
            },
            cx,
        );

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(p, IconName::Globe, "联网搜索策略", None))
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "网关默认模式"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                web_search_mode_description(mode),
                            )),
                    )
                    .child(div().flex_none().child(segmented)),
            );

        if needs_mcp_hint {
            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, Status::Idle))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "未检测到活跃的 MCP 插件；如需在不支持原生搜索的模型上启用插件模拟，请先安装 MCP Hub。",
                            )),
                    )
                    .child(
                        Button::new("settings-websearch-install-mcp")
                            .label("前往插件市场")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_plugins_tab(PluginTab::Catalog, cx);
                            })),
                    ),
            );
        }

        card.into_any_element()
    }

    #[cfg(target_os = "windows")]
    #[inline(never)]
    fn settings_windows_install_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let info = &live.install_info;
        let install_dir = if info.bin_dir.as_os_str().is_empty() {
            "~/.zenpie/bin/".to_string()
        } else {
            info.bin_dir.display().to_string()
        };
        let (mode_st, mode_label) = if info.portable_override {
            (Status::Warn, "便携模式")
        } else if info.running_from_install_dir {
            (Status::Ok, "已从安装目录运行")
        } else if info.installed_exe_exists {
            (Status::Ok, "已安装到本地目录")
        } else {
            (Status::Idle, "未安装到默认目录")
        };

        tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::HardDrive,
                "Windows 安装与快捷方式",
                Some(status_pill(p, mode_st, mode_label).into_any_element()),
            ))
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "程序安装目录"))
                    .child(truncating_mono_chip(p, install_dir, cx)),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "快捷方式状态"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(dot(
                                        p,
                                        if info.desktop_shortcut_exists {
                                            Status::Ok
                                        } else {
                                            Status::Idle
                                        },
                                    ))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        if info.desktop_shortcut_exists {
                                            "桌面快捷方式：已创建"
                                        } else {
                                            "桌面快捷方式：未找到"
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(dot(
                                        p,
                                        if info.start_menu_shortcut_exists {
                                            Status::Ok
                                        } else {
                                            Status::Idle
                                        },
                                    ))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        if info.start_menu_shortcut_exists {
                                            "开始菜单：已创建"
                                        } else {
                                            "开始菜单：未找到"
                                        },
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "如果误删了桌面或开始菜单图标，可随时一键恢复",
                    ))
                    .child(
                        Button::new("settings-recreate-shortcuts")
                            .label("重新创建桌面与开始菜单快捷方式")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RecreateWindowsShortcuts);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_local_service_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let (status_kind, status_label) = match live.status {
            Status::Ok => (Status::Ok, "运行中"),
            Status::Warn => (Status::Warn, "运行受限"),
            Status::Error => (Status::Error, "未就绪"),
            Status::Idle => (Status::Idle, "启动中…"),
        };

        tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Settings,
                "后台服务控制",
                Some(status_pill(p, status_kind, status_label).into_any_element()),
            ))
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "守护进程管理"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "需要查看接入地址或签发访问密钥时，请前往「本地网关与密钥」页",
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("settings-daemon-restart")
                                    .label("重启服务")
                                    .icon(IconName::RotateCw)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RestartDaemon);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("settings-daemon-shutdown")
                                    .label("停止服务")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ShutdownDaemon);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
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
                "当前本地服务正处于安全恢复模式，扩展插件已暂停加载。排查问题后点击「重启服务」即可恢复正常。",
            ))
            .into_any_element()
    }

    // ------------------------------------------------------------------ Storage & Updates Sub-Page

    #[inline(never)]
    fn settings_storage_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let home_dir = live
            .storage
            .as_ref()
            .map(|s| s.home_dir.clone())
            .unwrap_or_else(|| "~/.zenpie".into());
        let source_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.source_bytes))
            .unwrap_or_else(|| "—".into());
        let cache_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.cache_bytes))
            .unwrap_or_else(|| "—".into());
        let logs_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.logs_bytes))
            .unwrap_or_else(|| "—".into());

        let tile = |label: &'static str, val: String, hint: &'static str| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(14.))
                .rounded(px(10.))
                .bg(c(p.surface_container_high()))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(text(type_scale::SUB, p.text_secondary, label))
                .child(metric_text(p.text_primary, val))
                .child(text(type_scale::SUB, p.text_tertiary(), hint))
        };

        tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::HardDrive,
                "本地存储空间",
                Some(truncating_mono_chip(p, home_dir, cx).into_any_element()),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(tile("配置与数据", source_size, "config/ 与 data/"))
                    .child(tile("临时缓存", cache_size, "cache/（可安全清理）"))
                    .child(tile("运行日志", logs_size, "logs/（历史诊断文件）")),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            "清理缓存仅删除可重建的临时文件，绝不会影响你的配置、密钥与技能库。",
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("settings-open-logs-dir")
                                    .label("打开日志文件夹")
                                    .icon(IconName::FileText)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::OpenLogsDir);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("settings-clear-cache")
                                    .label("清理缓存")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ClearCache);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_ota_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let prefs = live
            .ota
            .as_ref()
            .map(|o| o.prefs.clone())
            .unwrap_or_default();
        let auto_disabled = live.ota.as_ref().is_some_and(|o| o.auto_disabled);
        let ota_state = live
            .ota
            .as_ref()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);
        let is_busy = matches!(
            ota_state,
            UpdateState::Checking | UpdateState::Downloading { .. }
        );

        let (st, state_text) = match &ota_state {
            UpdateState::Idle => (
                Status::Idle,
                format!(
                    "当前版本 v{}，可点击下方按钮检查新版本",
                    env!("CARGO_PKG_VERSION")
                ),
            ),
            UpdateState::Checking => (Status::Warn, "正在检查官方最新稳定版本…".to_string()),
            UpdateState::UpToDate => (
                Status::Ok,
                format!("当前已是最新版本 v{}", env!("CARGO_PKG_VERSION")),
            ),
            UpdateState::Available(offer) => (
                Status::Ok,
                format!("发现新版本 v{}，下载完成后重启即可升级", offer.version),
            ),
            UpdateState::Downloading { version } => {
                (Status::Warn, format!("正在下载并校验 v{version} 更新包…"))
            }
            UpdateState::Ready(prep) => (
                Status::Ok,
                format!("v{} 已下载并校验完成，重启即可生效", prep.version),
            ),
            UpdateState::Failed(err) => (Status::Error, format!("检查或下载更新失败：{err}")),
        };

        let mut actions = div().flex().items_center().gap(px(8.)).child(
            Button::new("ota-check-now")
                .label(if matches!(ota_state, UpdateState::Checking) {
                    "检查中…"
                } else {
                    "检查更新"
                })
                .icon(IconName::RefreshCw)
                .outline()
                .compact()
                .disabled(is_busy)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(live) = &mut this.live {
                        let _ = live.tx.send(Command::OtaCheck);
                        live.message = Some("正在检查客户端更新…".into());
                    }
                    cx.notify();
                })),
        );

        match &ota_state {
            UpdateState::Available(offer) => {
                let offer_dl = offer.clone();
                actions = actions.child(
                    Button::new("ota-download-now")
                        .label(format!("立即下载 v{}", offer.version))
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaDownload(offer_dl.clone()));
                                live.message = Some("正在下载并校验更新包…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            UpdateState::Ready(_) => {
                actions = actions.child(
                    Button::new("ota-restart-apply")
                        .label("立即重启更新")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaRestartAndApply);
                                live.message = Some("正在重启并应用更新…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            _ => {}
        }

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::RefreshCw,
                "软件更新",
                Some(
                    mono_chip(p, format!("v{}", env!("CARGO_PKG_VERSION")), cx).into_any_element(),
                ),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, st))
                    .child(text(type_scale::SUB, p.text_secondary, state_text)),
            );

        if auto_disabled {
            card = card.child(text(
                type_scale::SUB,
                p.warn,
                "当前处于开发版本或已手动禁用自动检查，仅支持手动点击检查更新。",
            ));
        }

        card = card
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "启动与每日自动检查更新",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "发现新版本时在顶部栏给出轻提示，不会打断当前工作",
                            )),
                    )
                    .child(
                        Switch::new("ota-auto-check")
                            .checked(prefs.auto_check)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = live
                                        .ota
                                        .as_ref()
                                        .map(|o| o.prefs.clone())
                                        .unwrap_or_default();
                                    next.auto_check = *checked;
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "发现新版本时自动在后台下载",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "下载并校验完成后仍由你手动决定何时重启生效",
                            )),
                    )
                    .child(
                        Switch::new("ota-auto-download")
                            .checked(prefs.auto_download)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = live
                                        .ota
                                        .as_ref()
                                        .map(|o| o.prefs.clone())
                                        .unwrap_or_default();
                                    next.auto_download = *checked;
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "自动更新安全插件",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "后台同步插件市场后自动升级未锁定且无新增权限的安全补丁；涉及权限扩张或原生扩展升格仍需手动确认",
                            )),
                    )
                    .child(
                        Switch::new("ota-auto-update-plugins")
                            .checked(prefs.auto_update_plugins)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = live
                                        .ota
                                        .as_ref()
                                        .map(|o| o.prefs.clone())
                                        .unwrap_or_default();
                                    next.auto_update_plugins = *checked;
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(div().pt(px(4.)).child(actions));

        card.into_any_element()
    }

    // ------------------------------------------------------------------ Access Keys & Zone Profiles

    #[inline(never)]
    fn settings_access_keys_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tx_admin = live.tx.clone();

        let header_right = Button::new("settings-add-admin-key")
            .label("创建管理密钥")
            .outline()
            .compact()
            .on_click(cx.listener(move |_, _, window, cx| {
                open_admin_key_sheet(window, cx, tx_admin.clone());
            }))
            .into_any_element();

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::Settings2,
                "访问密钥列表",
                Some(header_right),
            ));

        if let Some(issued) = &live.issued_key {
            card = card.child(self.settings_issued_key_banner(issued, cx));
        }

        // Client inference API keys.
        card = card.child(
            div()
                .pt(px(8.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("客户端访问密钥（{}）", live.api_keys.len()),
                )),
        );
        if live.api_keys.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未创建客户端访问密钥。点击右上角「创建访问密钥」即可为 AI 工具或自定义脚本签发独立密钥。",
            ));
        } else {
            for key in &live.api_keys {
                card = card.child(self.settings_api_key_row(key, cx));
            }
        }

        // Admin keys.
        let admin_count = live.admin_keys.len();
        card = card.child(
            div()
                .pt(px(12.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("管理密钥（{admin_count}）"),
                )),
        );
        for key in &live.admin_keys {
            card = card.child(self.settings_admin_key_row(key, admin_count <= 1, cx));
        }

        card.into_any_element()
    }

    #[inline(never)]
    fn settings_issued_key_banner(
        &self,
        issued: &IssuedKeyBanner,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let secret_copy = issued.secret.clone();
        let display_secret = mask_account(&issued.secret, self.hide_accounts());
        div()
            .p(px(14.))
            .rounded(px(10.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        format!(
                            "新{}已生成（{} · {}，关闭后无法再次查看完整内容）：",
                            issued.kind,
                            mask_account(&issued.label, self.hide_accounts()),
                            mask_account(&issued.id, self.hide_accounts())
                        ),
                    ))
                    .child(mono(p.text_primary, display_secret, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("settings-copy-issued-key")
                            .label("复制密钥")
                            .icon(IconName::Copy)
                            .primary()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    secret_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制新密钥到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("settings-dismiss-issued-key")
                            .label("我已保存")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.issued_key = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_api_key_row(&self, key: &KeySummary, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let kid = key.id.clone();
        let kid_copy = key.id.clone();
        let hover_bg = state_layer_hover(p, false);
        let raw_label = if key.label.trim().is_empty() {
            key.id.as_str()
        } else {
            key.label.as_str()
        };
        let label = mask_account(raw_label, hide);
        let masked_id = mask_account(&key.id, hide);

        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(agent) = &key.agent
            && !agent.trim().is_empty()
        {
            meta_parts.push(format!("绑定工具：{agent}"));
        }
        if let Some(zp) = &key.profile
            && !zp.trim().is_empty()
        {
            meta_parts.push(format!("访问规则：{zp}"));
        }
        if !key.allowed_zones.is_empty() {
            let zs: Vec<&str> = key.allowed_zones.iter().map(|z| z.label()).collect();
            meta_parts.push(format!("允许范围：{}", zs.join(" / ")));
        }
        if !key.allowed_envs.is_empty() {
            meta_parts.push(format!("允许环境：{}", key.allowed_envs.join("、")));
        }

        div()
            .px(px(10.))
            .py(px(10.))
            .rounded(px(8.))
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(type_scale::BODY, p.text_primary, label)
                                    .font_weight(weight(500)),
                            )
                            .child(mono_chip(p, masked_id, cx)),
                    )
                    .when(!meta_parts.is_empty(), |d| {
                        d.child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            meta_parts.join(" · "),
                        ))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new(SharedString::from(format!("copy-api-key-{}", key.id)))
                            .label("复制编号")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(kid_copy.clone()));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制密钥编号".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("rm-api-key-{}", key.id)))
                            .label("吊销")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RemoveApiKey { id: kid.clone() });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_admin_key_row(
        &self,
        key: &KeySummary,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let kid = key.id.clone();
        let hover_bg = state_layer_hover(p, false);
        let raw_label = if key.label.trim().is_empty() {
            key.id.as_str()
        } else {
            key.label.as_str()
        };

        div()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text(
                            type_scale::BODY,
                            p.text_primary,
                            mask_account(raw_label, hide),
                        )
                        .font_weight(weight(500)),
                    )
                    .child(mono_chip(p, mask_account(&key.id, hide), cx)),
            )
            .child(
                Button::new(SharedString::from(format!("rm-admin-key-{}", key.id)))
                    .label(if is_last {
                        "保留最后一把"
                    } else {
                        "吊销"
                    })
                    .danger()
                    .ghost()
                    .compact()
                    .disabled(is_last)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_last {
                            return;
                        }
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RemoveAdminKey { id: kid.clone() });
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_zone_profiles_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tx_add = live.tx.clone();
        let header_right = Button::new("settings-zp-add")
            .label("新增规则")
            .icon(IconName::Plus)
            .outline()
            .compact()
            .on_click(cx.listener(move |_, _, window, cx| {
                open_zone_profile_sheet(window, cx, tx_add.clone(), None);
            }))
            .into_any_element();

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Network,
                "访问范围规则",
                Some(header_right),
            ));

        if live.zone_profiles.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "创建访问范围规则后，可在签发访问密钥时绑定，防止内网敏感项目误发送到外部网络。",
            ));
        } else {
            for zp in &live.zone_profiles {
                card = card.child(self.settings_zone_profile_row(zp, live.tx.clone(), cx));
            }
        }

        card.into_any_element()
    }

    #[inline(never)]
    fn settings_zone_profile_row(
        &self,
        zp: &ZoneProfile,
        tx_edit: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let zp_edit = zp.clone();
        let zp_id_rm = zp.id.clone();
        let zones_desc = if zp.allowed_zones.is_empty() {
            "全部网络".to_string()
        } else {
            zp.allowed_zones
                .iter()
                .map(|z| z.label())
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let envs_desc = if zp.allowed_envs.is_empty() {
            "全部环境".to_string()
        } else {
            zp.allowed_envs.join("、")
        };

        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                if zp.label.trim().is_empty() {
                                    zp.id.clone()
                                } else {
                                    zp.label.clone()
                                },
                            ))
                            .child(mono_chip(p, zp.id.clone(), cx)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("允许网络：{zones_desc} · 允许环境：{envs_desc}"),
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("settings-zp-edit-{}", zp.id)))
                            .label("编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_zone_profile_sheet(
                                    window,
                                    cx,
                                    tx_edit.clone(),
                                    Some(zp_edit.clone()),
                                );
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("settings-zp-rm-{}", zp.id)))
                            .label("删除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RemoveZoneProfile {
                                        id: zp_id_rm.clone(),
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------------ Multi-Device Sync & Nodes

    #[inline(never)]
    fn settings_federation_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let (instance_id_val, local_zone_val) = live
            .overview
            .as_ref()
            .map(|o| {
                let iid = if o.status.instance_id.is_empty() {
                    "—".to_string()
                } else {
                    mask_account(&o.status.instance_id, self.hide_accounts())
                };
                (iid, zone_label(o.status.zone).to_string())
            })
            .unwrap_or_else(|| ("—".into(), "本机".into()));
        let tx_add = live.tx.clone();
        let header_right = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(mono_chip(
                p,
                format!("{instance_id_val} · {local_zone_val}"),
                cx,
            ))
            .child(
                Button::new("settings-peer-add")
                    .label("添加协同节点")
                    .icon(IconName::Plus)
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_peer_sheet(window, cx, tx_add.clone(), None);
                    })),
            )
            .into_any_element();

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Globe,
                "多节点协同",
                Some(header_right),
            ));

        if live.peers.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "当前仅使用本机服务。添加局域网或远程的其他 ZenPie 节点后，可直接共享使用对方提供的模型与工具。",
            ));
        } else {
            for peer in &live.peers {
                card = card.child(self.settings_peer_row(peer, live.tx.clone(), cx));
            }
        }
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_peer_row(
        &self,
        peer: &PeerInfo,
        tx_edit: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let peer_edit = peer.clone();
        let pid_probe = peer.id.clone();
        let pid_rm = peer.id.clone();
        let st = if !peer.enabled {
            Status::Idle
        } else {
            match peer.health {
                PeerHealth::Online => Status::Ok,
                PeerHealth::Degraded => Status::Warn,
                PeerHealth::Unreachable | _ => Status::Error,
            }
        };

        let mut meta_parts = vec![mask_account(&peer.inference_url, hide)];
        if let Some(env_tag) = &peer.env
            && !env_tag.trim().is_empty()
        {
            meta_parts.push(env_tag.clone());
        }
        if !peer.enabled {
            meta_parts.push("已停用".into());
        } else if peer.model_count > 0 || peer.mcp_tool_count > 0 {
            meta_parts.push(format!(
                "{} 模型 · {} 工具",
                peer.model_count, peer.mcp_tool_count
            ));
        }
        if let Some(ms) = peer.latency_ms {
            meta_parts.push(format!("{ms} ms"));
        }

        div()
            .pt(px(12.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, st))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                format!("{}（{}）", peer.name, zone_label(peer.zone)),
                            ))
                            .child(mono_chip(p, peer.id.clone(), cx)),
                    )
                    .child(
                        text(type_scale::SUB, p.text_secondary, meta_parts.join(" · "))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("set-edit-peer-{}", peer.id)))
                            .label("编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_peer_sheet(
                                    window,
                                    cx,
                                    tx_edit.clone(),
                                    Some(peer_edit.clone()),
                                );
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("set-probe-{}", peer.id)))
                            .label("测试连接")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::ProbePeer {
                                        id: pid_probe.clone(),
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("set-rm-peer-{}", peer.id)))
                            .label("移除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ =
                                        live.tx.send(Command::RemovePeer { id: pid_rm.clone() });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let sync = live.sync.clone().unwrap_or_default();
        let header_right = self.settings_sync_header_right(&sync, live.tx.clone(), cx);

        let mut card = tonal_section(p).p(px(20.)).gap(px(12.));
        card = card.child(section_heading(
            p,
            IconName::Github,
            "跨设备配置同步（私有 Git 仓库）",
            Some(header_right),
        ));
        card = card.child(self.settings_sync_summary_rows(&sync, cx));
        if !sync.remote_ahead.is_empty() || !sync.local_ahead.is_empty() {
            card = card.child(self.settings_sync_delta_box(&sync, cx));
        }
        card = card.child(self.settings_sync_toggle_enable_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_agents_md_row(live, &sync, cx));
        card = card.child(self.settings_sync_toggle_prefs_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_peers_row(&sync, cx));
        card = card.child(self.settings_sync_toggle_secrets_row(&sync, live.tx.clone(), cx));
        if let Some(phrase) = &live.generated_sync_key {
            card = card.child(self.settings_sync_key_banner(phrase, cx));
        }
        if !sync.pending_install_plugins.is_empty() {
            card = card
                .child(self.settings_sync_pending_plugins_row(&sync.pending_install_plugins, cx));
        }
        if !sync.pending_sync_agents.is_empty() {
            card = card.child(self.settings_sync_pending_agents_row(&sync.pending_sync_agents, cx));
        }
        if !sync.conflicts.is_empty() {
            card = card.child(self.settings_sync_conflicts_box(&sync.conflicts, cx));
        }
        card = card.child(self.settings_sync_actions_row(live.tx.clone(), cx));
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_header_right(
        &self,
        sync: &SyncStatus,
        tx_for_sheet: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let git_desc = if sync.git_available {
            sync.git_version
                .clone()
                .unwrap_or_else(|| "Git 已就绪".into())
        } else {
            "未安装 Git".into()
        };
        let cfg_for_sheet = sync.config.clone();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(status_pill(
                p,
                if sync.git_available {
                    Status::Ok
                } else {
                    Status::Warn
                },
                git_desc,
            ))
            .child(
                Button::new("sync-open-config")
                    .label(if sync.config.remote_url.is_empty() {
                        "绑定仓库"
                    } else {
                        "仓库设置"
                    })
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_sync_config_sheet(
                            window,
                            cx,
                            tx_for_sheet.clone(),
                            cfg_for_sheet.clone(),
                            false,
                        );
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_summary_rows(&self, sync: &SyncStatus, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let remote_desc = if sync.config.remote_url.is_empty() {
            "尚未绑定私有仓库".into()
        } else {
            format!(
                "{} ({})",
                mask_account(&sync.config.remote_url, hide),
                sync.config.branch
            )
        };
        let device_desc = if sync.config.device_name.trim().is_empty() {
            "自动使用本机名称".into()
        } else {
            mask_account(&sync.config.device_name, hide)
        };
        let proxy_desc = match sync.config.proxy.trim() {
            "" | "inherit" => "跟随全局网络设置".to_string(),
            "direct" => "直连网络".to_string(),
            other => mask_account(other, hide),
        };
        let auto_fetch_desc = if sync.config.auto_fetch_interval_mins == 0 {
            "手动触发".to_string()
        } else {
            format!("每 {} 分钟检查", sync.config.auto_fetch_interval_mins)
        };

        div()
            .pt(px(12.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        text(type_scale::SUB, p.text_secondary, "私有仓库与分支")
                            .flex_none()
                            .whitespace_nowrap(),
                    )
                    .child(truncating_mono_chip(p, remote_desc, cx)),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "设备名称 · 网络 · 检查频率",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("{device_desc} · {proxy_desc} · {auto_fetch_desc}"),
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "同步状态"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "{} · 待拉取 {} · 待推送 {} · 冲突 {}",
                            format_synced_ago(sync.last_synced_at),
                            sync.remote_ahead.len(),
                            sync.local_ahead.len(),
                            sync.conflicts.len()
                        ),
                    )),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_delta_box(&self, sync: &SyncStatus, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut delta_box = div()
            .p(px(12.))
            .rounded(px(10.))
            .bg(c(p.surface_container_high()))
            .flex()
            .flex_col()
            .gap(px(6.));
        if !sync.remote_ahead.is_empty() {
            let mut chips = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .items_center()
                .child(subtle_pill(
                    p,
                    format!("远端待拉取（{}）", sync.remote_ahead.len()),
                ));
            for path in sync.remote_ahead.iter().take(12) {
                chips = chips.child(mono_chip(p, path.clone(), cx));
            }
            if sync.remote_ahead.len() > 12 {
                chips = chips.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("… 共 {} 项", sync.remote_ahead.len()),
                ));
            }
            delta_box = delta_box.child(chips);
        }
        if !sync.local_ahead.is_empty() {
            let mut chips = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .items_center()
                .child(subtle_pill(
                    p,
                    format!("本地待推送（{}）", sync.local_ahead.len()),
                ));
            for path in sync.local_ahead.iter().take(12) {
                chips = chips.child(mono_chip(p, path.clone(), cx));
            }
            if sync.local_ahead.len() > 12 {
                chips = chips.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("… 共 {} 项", sync.local_ahead.len()),
                ));
            }
            delta_box = delta_box.child(chips);
        }
        delta_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_enable_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_toggle = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(text(type_scale::BODY, p.text_primary, "启用跨设备同步"))
            .child(
                Switch::new("settings-sync-enabled")
                    .checked(sync.enabled)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_toggle.clone();
                            next.enabled = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_agents_md_row(
        &self,
        live: &LiveMatrix,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_agents_md = sync.config.clone();
        let rules_status_label =
            if live.global_rules.exists && !live.global_rules.content.trim().is_empty() {
                format!("已编写 · {}", format_bytes(live.global_rules.bytes as u64))
            } else if live.global_rules.exists {
                "空文件".to_string()
            } else {
                "尚未创建".to_string()
            };
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "同步全局指令规则（AGENTS.md）",
                            ))
                            .child(text(type_scale::SUB, p.text_tertiary(), rules_status_label)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "拉取后会先提示确认差异，再写入本机 AI 工具配置",
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sync-goto-agents-md")
                            .label("去编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.goto(PageId::Agents);
                                this.open_global_rules_editor(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-sync-agents-md")
                            .checked(sync.config.sync_agents_md)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_agents_md.clone();
                                    next.sync_agents_md = *checked;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_prefs_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_prefs = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "同步外观与界面偏好"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "同步主题、强调色与缩放设置，自动忽略各设备不同的窗口尺寸与位置",
                    )),
            )
            .child(
                Switch::new("settings-sync-desktop-prefs")
                    .checked(sync.config.sync_desktop_prefs)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_prefs.clone();
                            next.sync_desktop_prefs = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_peers_row(
        &self,
        sync: &SyncStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let cfg_for_peers = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "同步协同节点清单（不含密钥）",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "仅同步节点地址与网络标签，每台设备独立保管自己的访问密钥",
                    )),
            )
            .child(
                Switch::new("settings-sync-peers-template")
                    .checked(sync.config.sync_peers_template)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = cfg_for_peers.clone();
                            next.sync_peers_template = *checked;
                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_toggle_secrets_row(
        &self,
        sync: &SyncStatus,
        tx_for_key_sheet: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let fp_desc = if sync.config.sync_secrets {
            match &sync.config.sync_key_fingerprint {
                Some(fp) => format!("已启用端到端加密（指纹 {}）", mask_account(fp, hide)),
                None => "已启用加密同步，但尚未设置同步口令（请先生成或录入）".into(),
            }
        } else {
            "默认关闭，不会向仓库上传任何加密密钥".into()
        };
        let cfg_for_key_sheet = sync.config.clone();
        let cfg_for_gen_key = sync.config.clone();
        let cfg_for_secrets = sync.config.clone();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::BODY, p.text_primary, "端到端加密同步密钥"))
                    .child(text(type_scale::SUB, p.text_secondary, fp_desc)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sync-import-key")
                            .label("录入同步口令")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_sync_config_sheet(
                                    window,
                                    cx,
                                    tx_for_key_sheet.clone(),
                                    cfg_for_key_sheet.clone(),
                                    true,
                                );
                            })),
                    )
                    .child(
                        Button::new("sync-gen-key")
                            .label("生成口令")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_gen_key.clone();
                                    next.sync_secrets = true;
                                    next.generate_sync_key = true;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-sync-secrets")
                            .checked(sync.config.sync_secrets)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_secrets.clone();
                                    next.sync_secrets = *checked;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_key_banner(&self, phrase: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let phrase_copy = phrase.to_string();
        let shown = mask_account(phrase, self.hide_accounts());
        div()
            .p(px(12.))
            .rounded(px(10.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "一次性同步恢复口令（请妥善保存，其他设备录入后才可解密密钥）：",
                    ))
                    .child(mono(p.text_primary, shown, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("sync-copy-key")
                            .label("复制")
                            .icon(IconName::Copy)
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    phrase_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制同步恢复口令到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sync-hide-key")
                            .label("我已保存")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.generated_sync_key = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_pending_plugins_row(
        &self,
        plugins: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap(px(10.))
            .child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "同步发现 {} 个待安装插件（{}），请在「插件管理」中确认权限后启用。",
                    plugins.len(),
                    plugins.join("、")
                ),
            ))
            .child(
                Button::new("sync-goto-plugins")
                    .label("前往插件市场")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_plugins_tab(PluginTab::Catalog, cx);
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_pending_agents_row(
        &self,
        agents: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap(px(10.))
            .child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "规则或配置已更新，受影响的 AI 工具（{}）待确认同步，请前往预览变更后应用。",
                    agents.join("、")
                ),
            ))
            .child(
                Button::new("sync-goto-agents")
                    .label("前往 AI 工具")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Agents);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_sync_conflicts_box(
        &self,
        conflicts: &[SyncConflictItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let mut conflicts_box = div()
            .p(px(14.))
            .rounded(px(10.))
            .bg(c(p.error).opacity(if p.is_dark() { 0.12 } else { 0.06 }))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(text(
                type_scale::BODY,
                p.error,
                format!(
                    "发现 {} 处配置冲突（已暂停写入，请逐项选择保留哪一侧）：",
                    conflicts.len()
                ),
            ));
        for citem in conflicts {
            conflicts_box = conflicts_box.child(self.settings_sync_conflict_item(citem, cx));
        }
        conflicts_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_conflict_item(
        &self,
        citem: &SyncConflictItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let p_keep = citem.path.clone();
        let p_accept = citem.path.clone();
        let local_snip = truncate_preview(&citem.local_preview, 6, 320);
        let remote_snip = truncate_preview(&citem.remote_preview, 6, 320);
        let mut item_box = div()
            .pt(px(8.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(6.));
        item_box = item_box.child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(mono(p.text_primary, citem.path.clone(), cx))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!(
                                "本机 {} · 远端 {}",
                                citem
                                    .local_hash
                                    .as_deref()
                                    .map_or("—", |h| &h[..h.len().min(8)]),
                                citem
                                    .remote_hash
                                    .as_deref()
                                    .map_or("—", |h| &h[..h.len().min(8)]),
                            ),
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new(SharedString::from(format!("sync-keep-{}", citem.path)))
                                .label("保留本地")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::SyncResolve {
                                            path: p_keep.clone(),
                                            choice: SyncResolutionChoice::KeepLocal,
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("sync-accept-{}", citem.path)))
                                .label("采纳远端")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::SyncResolve {
                                            path: p_accept.clone(),
                                            choice: SyncResolutionChoice::AcceptRemote,
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        );
        if !local_snip.is_empty() || !remote_snip.is_empty() {
            item_box = item_box.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(c(p.surface_container_high()))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(text(type_scale::SUB, p.text_secondary, "本机内容"))
                            .child(mono(
                                p.text_primary,
                                if local_snip.is_empty() {
                                    "（本机已删除或为空）".to_string()
                                } else {
                                    local_snip
                                },
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(c(p.surface_container_high()))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(text(type_scale::SUB, p.text_secondary, "远端内容"))
                            .child(mono(
                                p.text_primary,
                                if remote_snip.is_empty() {
                                    "（远端已删除或为空）".to_string()
                                } else {
                                    remote_snip
                                },
                                cx,
                            )),
                    ),
            );
        }
        item_box.into_any_element()
    }

    #[inline(never)]
    fn settings_sync_actions_row(
        &self,
        tx_for_snapshot: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .pt(px(6.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                Button::new("sync-fetch")
                    .label("检查远端更新")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncFetch);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-pull-preview")
                    .label("预览拉取")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPull { apply: false });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-pull-apply")
                    .label("拉取并应用")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPull { apply: true });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-push")
                    .label("推送本地变更")
                    .primary()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPush { message: None });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sync-offline-snapshot")
                    .label("离线导入 / 导出")
                    .icon(IconName::FileText)
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_sync_snapshot_sheet(window, cx, tx_for_snapshot.clone());
                    })),
            )
            .into_any_element()
    }
}

// ------------------------------------------------------------------ Network & Proxy Settings View (`网络与代理`)

struct NetworkInputs {
    http_proxy: Entity<InputState>,
    https_proxy: Entity<InputState>,
    all_proxy: Entity<InputState>,
    no_proxy: Entity<InputState>,
    test_url: Entity<InputState>,
    _subs: Vec<Subscription>,
}

pub(super) struct NetworkSettingsView {
    palette: Palette,
    tx: UnboundedSender<Command>,
    saved_config: NetworkConfigDto,
    mode_idx: usize,
    saved_test_url: String,
    inputs: Option<NetworkInputs>,
    dirty: bool,
    seen_config_seq: u64,
    save_requested_at_seq: Option<u64>,
    testing: bool,
    test_result: Option<Result<NetworkTestResultDto, String>>,
}

impl NetworkSettingsView {
    fn new(palette: Palette, live: &LiveMatrix) -> Self {
        Self {
            palette,
            tx: live.tx.clone(),
            mode_idx: network_mode_to_index(&live.network_config.mode),
            saved_config: live.network_config.clone(),
            saved_test_url: DEFAULT_PROXY_TEST_URL.to_string(),
            inputs: None,
            dirty: false,
            seen_config_seq: live.network_config_seq,
            save_requested_at_seq: None,
            testing: live.network_testing,
            test_result: live.network_test_result.clone(),
        }
    }

    fn sync(&mut self, palette: Palette, live: &LiveMatrix) -> bool {
        self.tx = live.tx.clone();
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.testing != live.network_testing {
            self.testing = live.network_testing;
            changed = true;
        }
        if self.test_result != live.network_test_result {
            self.test_result = live.network_test_result.clone();
            changed = true;
        }

        let confirmed_save = self
            .save_requested_at_seq
            .is_some_and(|req_seq| live.network_config_seq > req_seq);
        if confirmed_save {
            self.save_requested_at_seq = None;
            if self.dirty {
                self.dirty = false;
                changed = true;
            }
            if self.saved_config != live.network_config {
                self.saved_config = live.network_config.clone();
                self.mode_idx = network_mode_to_index(&self.saved_config.mode);
                changed = true;
            }
        } else if !self.dirty && self.saved_config != live.network_config {
            self.saved_config = live.network_config.clone();
            self.mode_idx = network_mode_to_index(&self.saved_config.mode);
            // Force refresh of proxy inputs on next render if not dirty (preserving `saved_test_url`).
            self.inputs = None;
            changed = true;
        } else if self.saved_config.effective_source != live.network_config.effective_source
            || self.saved_config.effective_proxy != live.network_config.effective_proxy
        {
            // Always keep read-only effective proxy summary fresh even while editing.
            self.saved_config.effective_source = live.network_config.effective_source.clone();
            self.saved_config.effective_proxy = live.network_config.effective_proxy.clone();
            changed = true;
        }
        self.seen_config_seq = live.network_config_seq;
        changed
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inputs.is_some() {
            return;
        }
        let cfg = &self.saved_config;
        let http_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.http_proxy.clone().unwrap_or_default())
                .placeholder("http://127.0.0.1:7897")
        });
        let https_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.https_proxy.clone().unwrap_or_default())
                .placeholder("http://127.0.0.1:7897")
        });
        let all_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.all_proxy.clone().unwrap_or_default())
                .placeholder("socks5://127.0.0.1:7890")
        });
        let no_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.no_proxy.clone())
                .placeholder("localhost,127.0.0.1,::1,.local")
        });
        let initial_test_url = self.saved_test_url.clone();
        let test_url = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial_test_url)
                .placeholder(DEFAULT_PROXY_TEST_URL)
        });
        let mut subs: Vec<Subscription> = [&http_proxy, &https_proxy, &all_proxy, &no_proxy]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.save_requested_at_seq = None;
                        if !this.dirty {
                            this.dirty = true;
                            cx.notify();
                        }
                    }
                })
            })
            .collect();
        subs.push(cx.subscribe_in(
            &test_url,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.saved_test_url = state.read(cx).value().to_string();
                }
            },
        ));
        self.inputs = Some(NetworkInputs {
            http_proxy,
            https_proxy,
            all_proxy,
            no_proxy,
            test_url,
            _subs: subs,
        });
    }

    fn current_test_url(&self, cx: &App) -> Option<String> {
        let raw = match &self.inputs {
            Some(inp) => inp.test_url.read(cx).value().trim().to_string(),
            None => self.saved_test_url.trim().to_string(),
        };
        if raw.is_empty() {
            Some(DEFAULT_PROXY_TEST_URL.to_string())
        } else {
            Some(raw)
        }
    }

    fn build_draft_config(&self, cx: &App) -> NetworkConfigDto {
        let opt_val = |ent: &Entity<InputState>| -> Option<String> {
            let s = ent.read(cx).value().trim().to_string();
            (!s.is_empty()).then_some(s)
        };
        let (http_proxy, https_proxy, all_proxy, no_proxy) = match &self.inputs {
            Some(inp) => (
                opt_val(&inp.http_proxy),
                opt_val(&inp.https_proxy),
                opt_val(&inp.all_proxy),
                inp.no_proxy.read(cx).value().trim().to_string(),
            ),
            None => (
                self.saved_config.http_proxy.clone(),
                self.saved_config.https_proxy.clone(),
                self.saved_config.all_proxy.clone(),
                self.saved_config.no_proxy.clone(),
            ),
        };
        NetworkConfigDto {
            mode: network_index_to_mode(self.mode_idx).to_string(),
            http_proxy,
            https_proxy,
            all_proxy,
            no_proxy,
            effective_source: self.saved_config.effective_source.clone(),
            effective_proxy: self.saved_config.effective_proxy.clone(),
        }
    }
}

impl Render for NetworkSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let mode_labels = ["跟随系统代理", "自定义代理", "直连网络"];

        let mut mode_track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.segment_track()));
        for (i, label) in mode_labels.into_iter().enumerate() {
            let active = self.mode_idx == i;
            let fg = if active {
                p.on_primary_container()
            } else {
                p.text_secondary
            };
            mode_track = mode_track.child(
                div()
                    .debug_selector(move || format!("net-mode-{i}"))
                    .id(SharedString::from(format!("net-mode-{i}")))
                    .h(px(30.))
                    .px(px(14.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container())))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.mode_idx != i {
                            this.mode_idx = i;
                            this.dirty = true;
                            this.save_requested_at_seq = None;
                            cx.notify();
                        }
                    })),
            );
        }

        let effective_summary = match (
            self.saved_config.effective_source.as_deref(),
            self.saved_config
                .effective_proxy
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
        ) {
            (Some(src), Some(proxy)) => {
                format!("当前生效：{} · {proxy}", friendly_proxy_source(src))
            }
            (Some(src), None) => format!("当前生效：{}", friendly_proxy_source(src)),
            (None, Some(proxy)) => format!("当前生效：{proxy}"),
            (None, None) => "当前生效：自动检测系统代理".into(),
        };

        let mut proxy_card = tonal_section(&p)
            .p(px(20.))
            .gap(px(16.))
            .child(section_heading(
                &p,
                IconName::Globe,
                "代理连接模式",
                Some(text(type_scale::SUB, p.text_secondary, effective_summary).into_any_element()),
            ))
            .child(div().flex().child(mode_track));

        if self.mode_idx == 1
            && let Some(inp) = &self.inputs
        {
            proxy_card = proxy_card.child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(
                                div()
                                    .debug_selector(|| "net-http-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(type_scale::SUB, p.text_primary, "HTTP 代理"))
                                    .child(Input::new(&inp.http_proxy)),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "net-https-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(type_scale::SUB, p.text_primary, "HTTPS 代理"))
                                    .child(Input::new(&inp.https_proxy)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(
                                div()
                                    .debug_selector(|| "net-all-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        "SOCKS / 全部代理（ALL_PROXY）",
                                    ))
                                    .child(Input::new(&inp.all_proxy)),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "net-no-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        "不走代理的地址（NO_PROXY）",
                                    ))
                                    .child(Input::new(&inp.no_proxy)),
                            ),
                    ),
            );
        } else if self.mode_idx == 0 {
            proxy_card = proxy_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "自动读取系统网络代理或环境变量（HTTP_PROXY / HTTPS_PROXY / ALL_PROXY），适合日常开箱即用。",
            ));
        } else {
            proxy_card = proxy_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "忽略系统代理与环境变量，所有出站请求直接连接目标服务器。",
            ));
        }

        if let Some(inp) = &self.inputs {
            proxy_card = proxy_card.child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(text(
                        type_scale::SUB,
                        p.text_primary,
                        "连通性测试地址（支持 http:// 与 https://）",
                    ))
                    .child(
                        div()
                            .debug_selector(|| "net-test-url-input".to_string())
                            .w_full()
                            .child(Input::new(&inp.test_url)),
                    ),
            );
        }

        // Action bar: primary save + secondary test + dirty status hint.
        proxy_card = proxy_card.child(
            div()
                .pt(px(12.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div().debug_selector(|| "net-save-apply".to_string()).child(
                                Button::new("net-save-apply")
                                    .label("保存并立即生效")
                                    .primary()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cfg = this.build_draft_config(cx);
                                        this.save_requested_at_seq = Some(this.seen_config_seq);
                                        let _ = this.tx.send(Command::SaveNetworkConfig(cfg));
                                        cx.notify();
                                    })),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "net-test-proxy".to_string()).child(
                                Button::new("net-test-proxy")
                                    .label(if self.testing {
                                        "正在测试连通性…"
                                    } else {
                                        "测试代理连通性"
                                    })
                                    .icon(IconName::RefreshCw)
                                    .outline()
                                    .compact()
                                    .disabled(self.testing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cfg = this.build_draft_config(cx);
                                        let test_url = this.current_test_url(cx);
                                        this.testing = true;
                                        let _ = this.tx.send(Command::TestNetworkProxy {
                                            config: Some(cfg),
                                            test_url,
                                        });
                                        cx.notify();
                                    })),
                            ),
                        ),
                )
                .when(self.dirty, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "net-dirty-hint".to_string())
                            .child(text(
                                type_scale::SUB,
                                p.warn,
                                if self.save_requested_at_seq.is_some() {
                                    "正在保存代理更改…"
                                } else {
                                    "有未保存的代理更改"
                                },
                            )),
                    )
                }),
        );

        // Live connectivity test result banner.
        if let Some(res) = &self.test_result {
            let banner = match res {
                Ok(ok) => {
                    let proxy_note = ok
                        .effective_proxy
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|pr| format!(" · 经由 {pr}"))
                        .unwrap_or_default();
                    div()
                        .debug_selector(|| "net-test-result-ok".to_string())
                        .p(px(12.))
                        .rounded(px(10.))
                        .bg(c(p.ok).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    Icon::new(IconName::CircleCheck)
                                        .size(px(15.))
                                        .text_color(c(p.ok)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    p.ok,
                                    format!(
                                        "代理连通正常 · HTTP {} · {} ms · {}{proxy_note}",
                                        ok.status,
                                        ok.latency_ms,
                                        friendly_proxy_source(&ok.source)
                                    ),
                                )),
                        )
                        .child(mono(p.text_secondary, ok.test_url.clone(), cx))
                }
                Err(err) => div()
                    .debug_selector(|| "net-test-result-err".to_string())
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(c(p.error).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(15.))
                            .text_color(c(p.error)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.error,
                        format!("连通测试失败：{err}"),
                    )),
            };
            proxy_card = proxy_card.child(banner);
        }

        // Plain helper note.
        let helper_note = div().px(px(4.)).child(text(
            type_scale::SUB,
            p.text_secondary,
            "仅保存在本机 ~/.zenpie/config/network.toml，不会同步到其他设备；保存后网关、更新检查与插件下载立即生效。",
        ));

        div()
            .w_full()
            .max_w(px(840.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(page_header_bar(
                &p,
                "网络与代理",
                Some("统一配置本地服务、模型供应商请求、插件市场与软件更新的网络代理".into()),
                None,
            ))
            .child(proxy_card)
            .child(helper_note)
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

// ------------------------------------------------------------------ 1. Cross-Device Git Sync Sheet

struct SyncConfigSheet {
    tx: UnboundedSender<Command>,
    base: SyncConfigDto,
    remote_url: Entity<InputState>,
    branch: Entity<InputState>,
    device_name: Entity<InputState>,
    proxy_mode: usize,
    proxy_custom: Entity<InputState>,
    auto_fetch: Entity<InputState>,
    sync_key_phrase: Entity<InputState>,
    error: Option<String>,
}

fn open_sync_config_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    base: SyncConfigDto,
    focus_key: bool,
) {
    let (proxy_mode, custom_val) = match base.proxy.trim() {
        "" | "inherit" => (0, String::new()),
        "direct" => (1, String::new()),
        other => (2, other.to_string()),
    };
    let remote_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.remote_url.clone())
            .placeholder("git@github.com:yourname/zenpie-sync.git 或 https://...")
    });
    let branch = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(if base.branch.trim().is_empty() {
                "main".to_string()
            } else {
                base.branch.clone()
            })
            .placeholder("main")
    });
    let device_name = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.device_name.clone())
            .placeholder("留空自动使用本机名称（如 macbook-pro）")
    });
    let proxy_custom = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(custom_val)
            .placeholder("http://127.0.0.1:7897 或 socks5://127.0.0.1:7890")
    });
    let auto_fetch = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.auto_fetch_interval_mins.to_string())
            .placeholder("0 表示手动检查，如 30")
    });
    let sync_key_phrase = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("可选：在新设备上录入其他设备生成的同步恢复口令")
    });
    let focus_target = if focus_key {
        sync_key_phrase.clone()
    } else {
        remote_url.clone()
    };
    let view = cx.new(|_| SyncConfigSheet {
        tx,
        base,
        remote_url,
        branch,
        device_name,
        proxy_mode,
        proxy_custom,
        auto_fetch,
        sync_key_phrase,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title("配置跨设备同步仓库")
            .child(view.clone())
    });
}

impl SyncConfigSheet {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remote_url = self.remote_url.read(cx).value().trim().to_string();
        let branch_raw = self.branch.read(cx).value().trim().to_string();
        let branch = if branch_raw.is_empty() {
            "main".to_string()
        } else {
            branch_raw
        };
        let device_name = self.device_name.read(cx).value().trim().to_string();
        let proxy = match self.proxy_mode {
            0 => "inherit".to_string(),
            1 => "direct".to_string(),
            _ => {
                let custom = self.proxy_custom.read(cx).value().trim().to_string();
                if custom.is_empty() {
                    self.error = Some("选择自定义代理时请填写代理地址，或切回「跟随全局」".into());
                    cx.notify();
                    return;
                }
                custom
            }
        };
        let auto_fetch_raw = self.auto_fetch.read(cx).value().trim().to_string();
        let auto_fetch_interval_mins = if auto_fetch_raw.is_empty() {
            0
        } else {
            match auto_fetch_raw.parse::<u32>() {
                Ok(v) => v,
                Err(_) => {
                    self.error = Some("自动检查频率需要填写非负整数（分钟）".into());
                    cx.notify();
                    return;
                }
            }
        };
        let phrase_raw = self.sync_key_phrase.read(cx).value().trim().to_string();
        let sync_key_phrase = if phrase_raw.is_empty() {
            None
        } else {
            Some(phrase_raw)
        };
        let mut next = self.base.clone();
        let was_empty = next.remote_url.trim().is_empty();
        next.remote_url = remote_url.clone();
        next.branch = branch;
        next.device_name = device_name;
        next.proxy = proxy;
        next.auto_fetch_interval_mins = auto_fetch_interval_mins;
        next.generate_sync_key = false;
        if sync_key_phrase.is_some() {
            next.sync_secrets = true;
        }
        next.sync_key_phrase = sync_key_phrase;
        if remote_url.is_empty() {
            next.enabled = false;
        } else if was_empty {
            next.enabled = true;
        }
        let _ = self.tx.send(Command::SyncUpdateConfig(next));
        window.close_sheet(cx);
    }

    fn unlink(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.base.clone();
        next.enabled = false;
        next.remote_url.clear();
        next.sync_key_phrase = None;
        next.generate_sync_key = false;
        let _ = self.tx.send(Command::SyncUpdateConfig(next));
        window.close_sheet(cx);
    }
}

impl Render for SyncConfigSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let has_remote = !self.base.remote_url.trim().is_empty();
        let proxy_labels = ["跟随全局", "直连网络", "自定义代理"];

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(
                "仅通过本机 Git 与你自己的私有仓库同步配置，不会上传明文密钥或本机端口状态。",
            ))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("私有 Git 仓库地址"))
                    .child(Input::new(&self.remote_url)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("分支"))
                            .child(Input::new(&self.branch)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("本机设备名称"))
                            .child(Input::new(&self.device_name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("Git 网络代理"))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .children(proxy_labels.iter().enumerate().map(|(idx, label)| {
                                let active = self.proxy_mode == idx;
                                Button::new(SharedString::from(format!("sync-proxy-mode-{idx}")))
                                    .label(*label)
                                    .compact()
                                    .when(active, |b| b.primary())
                                    .when(!active, |b| b.outline())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.proxy_mode = idx;
                                        this.error = None;
                                        cx.notify();
                                    }))
                            })),
                    )
                    .when(self.proxy_mode == 2, |d| {
                        d.child(Input::new(&self.proxy_custom))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("自动检查远端更新周期（分钟，0 为手动）"),
                    )
                    .child(Input::new(&self.auto_fetch)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("录入同步恢复口令（可选，开启加密同步时使用）"),
                    )
                    .child(Input::new(&self.sync_key_phrase))
                    .child(div().text_xs().text_color(muted).child(
                        if let Some(fp) = &self.base.sync_key_fingerprint {
                            format!("当前已绑定恢复口令（指纹 {fp}），留空则保持不变。")
                        } else {
                            "口令仅保存在本机系统钥匙串中，绝不会上传到 Git 仓库。".into()
                        },
                    )),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().when(has_remote, |d| {
                        d.child(
                            Button::new("sync-sheet-unlink")
                                .label("解绑仓库")
                                .danger()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.unlink(window, cx);
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("sync-sheet-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| {
                                        window.close_sheet(cx);
                                    }),
                            )
                            .child(
                                Button::new("sync-sheet-save")
                                    .label("保存配置")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 2. Offline Snapshot Sheet

struct SyncSnapshotSheet {
    tx: UnboundedSender<Command>,
    include_secrets: bool,
    payload: Entity<TextareaState>,
    busy: bool,
    status_msg: Option<String>,
    error: Option<String>,
    _task: Option<Task<()>>,
}

fn open_sync_snapshot_sheet(window: &mut Window, cx: &mut App, tx: UnboundedSender<Command>) {
    let payload = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(16)
            .placeholder("点击「导出配置」生成 JSON，或粘贴来自其他设备的配置 JSON 后点击「导入」…")
    });
    let view = cx.new(|_| SyncSnapshotSheet {
        tx,
        include_secrets: false,
        payload,
        busy: false,
        status_msg: None,
        error: None,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _, _| {
        sheet
            .size(px(620.))
            .overlay_closable(false)
            .title("离线配置导入 / 导出")
            .child(view.clone())
    });
}

impl SyncSnapshotSheet {
    fn export_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        self.status_msg = None;
        let tx = self.tx.clone();
        let include_secrets = self.include_secrets;
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            let sent = tx
                .send(Command::SyncExportSnapshot {
                    include_secrets,
                    reply,
                })
                .is_ok();
            let res = if sent {
                rx.await
                    .unwrap_or_else(|_| Err("本地服务连接已关闭".into()))
            } else {
                Err("本地服务连接已关闭".into())
            };
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match res {
                    Ok(json) => {
                        view.payload.update(cx, |state, cx| {
                            state.set_value(json, window, cx);
                        });
                        view.status_msg = Some("已导出当前配置快照，可复制到另一台设备导入".into());
                    }
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn import_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        let json = self.payload.read(cx).value().trim().to_string();
        if json.is_empty() {
            self.error = Some("请先粘贴配置 JSON 再执行导入".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        self.status_msg = None;
        let tx = self.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            let sent = tx.send(Command::SyncImportSnapshot { json, reply }).is_ok();
            let res = if sent {
                rx.await
                    .unwrap_or_else(|_| Err("本地服务连接已关闭".into()))
            } else {
                Err("本地服务连接已关闭".into())
            };
            let _ = this.update_in(cx, |view, _, cx| {
                view.busy = false;
                match res {
                    Ok(msg) => view.status_msg = Some(msg),
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for SyncSnapshotSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let has_payload = !self.payload.read(cx).value().trim().is_empty();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(
                "适用于离线设备间的配置迁移，导入时会自动使用本机加密密钥重新保护敏感凭据。",
            ))
            .child(
                Checkbox::new("sync-snapshot-include-secrets")
                    .label("导出时包含密钥明文（高敏感，请仅通过离线加密方式传输）")
                    .checked(self.include_secrets)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.include_secrets = *checked;
                        cx.notify();
                    })),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .when_some(self.status_msg.clone(), |d, msg| {
                d.child(div().text_sm().text_color(cx.theme().foreground).child(msg))
            })
            .child(Textarea::new(&self.payload).h(px(320.)))
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new("sync-snapshot-export")
                                    .label(if self.busy {
                                        "处理中…"
                                    } else {
                                        "导出配置"
                                    })
                                    .outline()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.export_now(window, cx);
                                    })),
                            )
                            .when(has_payload, |d| {
                                d.child(
                                    Button::new("sync-snapshot-copy")
                                        .label("复制 JSON")
                                        .icon(IconName::Copy)
                                        .ghost()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let content = this.payload.read(cx).value().to_string();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                content,
                                            ));
                                            this.status_msg = Some("已复制配置内容到剪贴板".into());
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("sync-snapshot-close")
                                    .label("关闭")
                                    .ghost()
                                    .on_click(|_, window, cx| {
                                        window.close_sheet(cx);
                                    }),
                            )
                            .child(
                                Button::new("sync-snapshot-import")
                                    .label("导入配置")
                                    .primary()
                                    .disabled(self.busy || !has_payload)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_now(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 3. Peer Form Sheet

struct PeerFormSheet {
    tx: UnboundedSender<Command>,
    editing_id: Option<String>,
    id: Entity<InputState>,
    name: Entity<InputState>,
    zone_idx: usize,
    env: Entity<InputState>,
    inference_url: Entity<InputState>,
    admin_url: Entity<InputState>,
    api_key: Entity<InputState>,
    proxy: Entity<InputState>,
    enabled: bool,
    allow_insecure_http: bool,
    error: Option<String>,
}

fn open_peer_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    existing: Option<PeerInfo>,
) {
    let editing_id = existing.as_ref().map(|p| p.id.clone());
    let zone_idx = match existing.as_ref().map(|p| p.zone) {
        None => 0,
        Some(NetworkZone::Local) => 1,
        Some(NetworkZone::Intranet) => 2,
        Some(NetworkZone::External) | Some(_) => 3,
    };
    let id = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.id.clone()))
            .placeholder("小写字母、数字或连字符，如 office-gpu")
    });
    let name = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.name.clone()))
            .placeholder("显示名称，如 公司主机")
    });
    let env = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.env.clone())
                    .unwrap_or_default(),
            )
            .placeholder("可选环境标签，如 公司 / 家里 / 云端")
    });
    let inference_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .map_or(String::new(), |p| p.inference_url.clone()),
            )
            .placeholder("https://zp.example.com 或 http://10.0.0.5:3625")
    });
    let admin_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.admin_url.clone())
                    .unwrap_or_default(),
            )
            .placeholder("可选：对方管理地址")
    });
    let api_key = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(if existing.is_some() {
                "留空保持原访问密钥不变"
            } else {
                "必填：对方节点签发的访问密钥（自动加密保存）"
            })
    });
    let proxy = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.proxy.clone())
                    .unwrap_or_default(),
            )
            .placeholder("留空跟随全局代理，或填写 direct / http://127.0.0.1:7897")
    });
    let enabled = existing.as_ref().is_none_or(|p| p.enabled);
    let allow_insecure_http = existing.as_ref().is_some_and(|p| p.allow_insecure_http);
    let title = if editing_id.is_some() {
        "编辑协同节点"
    } else {
        "添加协同节点"
    };
    let focus_target = if editing_id.is_some() {
        name.clone()
    } else {
        id.clone()
    };
    let view = cx.new(|_| PeerFormSheet {
        tx,
        editing_id,
        id,
        name,
        zone_idx,
        env,
        inference_url,
        admin_url,
        api_key,
        proxy,
        enabled,
        allow_insecure_http,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title(title)
            .child(view.clone())
    });
}

impl PeerFormSheet {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        let inference_url = self.inference_url.read(cx).value().trim().to_string();
        if inference_url.is_empty() {
            self.error = Some("请填写对方服务地址".into());
            cx.notify();
            return;
        }
        let env_str = self.env.read(cx).value().trim().to_string();
        let env = (!env_str.is_empty()).then_some(env_str);
        let admin_str = self.admin_url.read(cx).value().trim().to_string();
        let admin_url = (!admin_str.is_empty()).then_some(admin_str);
        let proxy_str = self.proxy.read(cx).value().trim().to_string();
        let proxy = (!proxy_str.is_empty()).then_some(proxy_str);
        let api_key_str = self.api_key.read(cx).value().trim().to_string();
        let zone = match self.zone_idx {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };

        if let Some(existing_id) = &self.editing_id {
            let req = UpdatePeerRequest {
                name: (!name.is_empty()).then_some(name),
                zone,
                env,
                inference_url: Some(inference_url),
                admin_url,
                api_key: (!api_key_str.is_empty()).then_some(api_key_str),
                proxy,
                enabled: Some(self.enabled),
                allow_insecure_http: Some(self.allow_insecure_http),
            };
            let _ = self.tx.send(Command::UpdatePeer {
                id: existing_id.clone(),
                req,
            });
            window.close_sheet(cx);
            return;
        }

        let id = self.id.read(cx).value().trim().to_string();
        if id.is_empty()
            || !id
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            self.error = Some("节点标识必填，且仅限小写字母、数字、- 与 _".into());
            cx.notify();
            return;
        }
        if api_key_str.is_empty() {
            self.error = Some("新增节点必须填写对方签发的访问密钥".into());
            cx.notify();
            return;
        }
        let req = AddPeerRequest {
            id: id.clone(),
            name: if name.is_empty() { id } else { name },
            zone,
            env,
            inference_url,
            admin_url,
            api_key: api_key_str,
            proxy,
            extra_roots: Vec::new(),
            allow_insecure_http: self.allow_insecure_http,
            enabled: self.enabled,
        };
        let _ = self.tx.send(Command::AddPeer(req));
        window.close_sheet(cx);
    }
}

impl Render for PeerFormSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let is_edit = self.editing_id.is_some();
        let zone_opts: &[(usize, &str)] = if is_edit {
            &[(1, "本机"), (2, "内网"), (3, "远端")]
        } else {
            &[(0, "自动识别"), (1, "本机"), (2, "内网"), (3, "远端")]
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("节点标识"))
                            .child(if let Some(eid) = &self.editing_id {
                                div()
                                    .px(px(10.))
                                    .py(px(7.))
                                    .rounded(px(6.))
                                    .bg(cx.theme().muted)
                                    .text_sm()
                                    .text_color(muted)
                                    .child(eid.clone())
                                    .into_any_element()
                            } else {
                                Input::new(&self.id).into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("显示名称"))
                            .child(Input::new(&self.name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("节点服务地址"))
                    .child(Input::new(&self.inference_url)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("节点访问密钥"))
                    .child(Input::new(&self.api_key)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("所属网络位置"))
                    .child(div().flex().gap(px(6.)).children(zone_opts.iter().map(
                        |(idx, label)| {
                            let idx = *idx;
                            let active = self.zone_idx == idx;
                            Button::new(SharedString::from(format!("peer-zone-{idx}")))
                                .label(*label)
                                .compact()
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.zone_idx = idx;
                                    cx.notify();
                                }))
                        },
                    ))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("环境标签（可选）"))
                            .child(Input::new(&self.env)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("独立代理（可选）"))
                            .child(Input::new(&self.proxy)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("管理地址（可选）"))
                    .child(Input::new(&self.admin_url)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .child(
                        Checkbox::new("peer-form-enabled")
                            .label("启用该节点")
                            .checked(self.enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.enabled = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("peer-form-insecure-http")
                            .label("允许局域网 HTTP 连接")
                            .checked(self.allow_insecure_http)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.allow_insecure_http = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("peer-form-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.close_sheet(cx);
                            }),
                    )
                    .child(
                        Button::new("peer-form-save")
                            .label(if is_edit {
                                "保存修改"
                            } else {
                                "添加节点"
                            })
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 4. Access Key Create Sheets

struct ApiKeyCreateSheet {
    tx: UnboundedSender<Command>,
    zone_profiles: Vec<ZoneProfile>,
    agents: Vec<String>,
    label: Entity<InputState>,
    agent: Entity<InputState>,
    models: Entity<InputState>,
    allowed_envs: Entity<InputState>,
    selected_profile: Option<String>,
    allow_local: bool,
    allow_intranet: bool,
    allow_external: bool,
    error: Option<String>,
}

fn open_api_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    zone_profiles: Vec<ZoneProfile>,
    agents: Vec<String>,
) {
    let label = cx
        .new(|cx| InputState::new(window, cx).placeholder("备注名称，如 cursor-work 或 my-script"));
    let agent = cx.new(|cx| {
        InputState::new(window, cx).placeholder("可选：绑定 AI 工具名称（如 claude / opencode）")
    });
    let models = cx.new(|cx| {
        InputState::new(window, cx).placeholder("可选：限制可用模型，逗号分隔（留空为不限）")
    });
    let allowed_envs = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("可选：限制允许的环境标签，逗号分隔（如 公司, 家里）")
    });
    let focus_target = label.clone();
    let view = cx.new(|_| ApiKeyCreateSheet {
        tx,
        zone_profiles,
        agents,
        label,
        agent,
        models,
        allowed_envs,
        selected_profile: None,
        allow_local: false,
        allow_intranet: false,
        allow_external: false,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(true)
            .title("创建客户端访问密钥")
            .child(view.clone())
    });
}

impl Render for ApiKeyCreateSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let profiles = self.zone_profiles.clone();
        let agents = self.agents.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("密钥备注（必填）"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("绑定 AI 工具（可选）"))
                    .child(Input::new(&self.agent))
                    .when(!agents.is_empty(), |d| {
                        d.child(div().flex().flex_wrap().gap(px(6.)).children(
                            agents.into_iter().map(|ag| {
                                let ag_click = ag.clone();
                                Button::new(SharedString::from(format!("apikey-ag-{ag}")))
                                    .label(ag)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.agent.update(cx, |s, cx| {
                                            s.set_value(ag_click.clone(), window, cx);
                                        });
                                        cx.notify();
                                    }))
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的模型（可选）"),
                    )
                    .child(Input::new(&self.models)),
            )
            .when(!profiles.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_sm()
                                .text_color(fg)
                                .child("绑定访问范围规则（可选）"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    Button::new("apikey-zp-none")
                                        .label("不限制")
                                        .compact()
                                        .when(self.selected_profile.is_none(), |b| b.primary())
                                        .when(self.selected_profile.is_some(), |b| b.outline())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.selected_profile = None;
                                            cx.notify();
                                        })),
                                )
                                .children(profiles.into_iter().map(|zp| {
                                    let active =
                                        self.selected_profile.as_deref() == Some(zp.id.as_str());
                                    let id = zp.id.clone();
                                    let title = if zp.label.trim().is_empty() {
                                        zp.id.clone()
                                    } else {
                                        zp.label.clone()
                                    };
                                    Button::new(SharedString::from(format!("apikey-zp-{id}")))
                                        .label(title)
                                        .compact()
                                        .when(active, |b| b.primary())
                                        .when(!active, |b| b.outline())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_profile = Some(id.clone());
                                            cx.notify();
                                        }))
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的网络范围（均不勾选表示不限）"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(
                                Checkbox::new("apikey-z-local")
                                    .label("本机")
                                    .checked(self.allow_local)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_local = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("apikey-z-intranet")
                                    .label("内网")
                                    .checked(self.allow_intranet)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_intranet = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("apikey-z-external")
                                    .label("远端")
                                    .checked(self.allow_external)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_external = *v;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许的环境标签（可选）"),
                    )
                    .child(Input::new(&self.allowed_envs))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("创建后完整密钥仅展示一次，请及时复制保存。"),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("apikey-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("apikey-create")
                            .label("创建密钥")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let label = this.label.read(cx).value().trim().to_string();
                                if label.is_empty() {
                                    this.error = Some("请填写密钥备注名称".into());
                                    cx.notify();
                                    return;
                                }
                                let agent_raw = this.agent.read(cx).value().trim().to_string();
                                let mut allowed_zones = Vec::new();
                                if this.allow_local {
                                    allowed_zones.push(NetworkZone::Local);
                                }
                                if this.allow_intranet {
                                    allowed_zones.push(NetworkZone::Intranet);
                                }
                                if this.allow_external {
                                    allowed_zones.push(NetworkZone::External);
                                }
                                let req = NewKeyRequest {
                                    label,
                                    agent: (!agent_raw.is_empty()).then_some(agent_raw),
                                    models: split_csv(&this.models.read(cx).value()),
                                    allowed_zones,
                                    allowed_envs: split_csv(&this.allowed_envs.read(cx).value()),
                                    profile: this.selected_profile.clone(),
                                };
                                let _ = this.tx.send(Command::CreateApiKey(req));
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}

struct AdminKeyCreateSheet {
    tx: UnboundedSender<Command>,
    label: Entity<InputState>,
    error: Option<String>,
}

fn open_admin_key_sheet(window: &mut Window, cx: &mut App, tx: UnboundedSender<Command>) {
    let label = cx.new(|cx| {
        InputState::new(window, cx).placeholder("管理密钥备注，如 remote-desktop 或 automation")
    });
    let focus_target = label.clone();
    let view = cx.new(|_| AdminKeyCreateSheet {
        tx,
        label,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(440.))
            .overlay_closable(true)
            .title("创建管理密钥")
            .child(view.clone())
    });
}

impl Render for AdminKeyCreateSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("管理密钥拥有完整配置权限，请仅授予受信任的桌面端或自动化工具。"),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("备注名称（必填）"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("adminkey-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("adminkey-create")
                            .label("创建管理密钥")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let label = this.label.read(cx).value().trim().to_string();
                                if label.is_empty() {
                                    this.error = Some("请填写管理密钥备注名称".into());
                                    cx.notify();
                                    return;
                                }
                                let _ = this.tx.send(Command::CreateAdminKey { label });
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}

// ------------------------------------------------------------------ 5. Zone Profile Sheet

struct ZoneProfileFormSheet {
    tx: UnboundedSender<Command>,
    editing_id: Option<String>,
    id: Entity<InputState>,
    label: Entity<InputState>,
    allow_local: bool,
    allow_intranet: bool,
    allow_external: bool,
    allowed_envs: Entity<InputState>,
    error: Option<String>,
}

fn open_zone_profile_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    existing: Option<ZoneProfile>,
) {
    let editing_id = existing.as_ref().map(|p| p.id.clone());
    let id = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.id.clone()))
            .placeholder("规则标识，如 corp-intranet-only")
    });
    let label = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.label.clone()))
            .placeholder("显示名称，如 公司项目 · 仅内网")
    });
    let allowed_envs = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .map_or(String::new(), |p| p.allowed_envs.join(", ")),
            )
            .placeholder("可选：逗号分隔的环境标签，如 公司")
    });
    let allow_local = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::Local));
    let allow_intranet = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::Intranet));
    let allow_external = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::External));
    let title = if editing_id.is_some() {
        "编辑访问范围规则"
    } else {
        "新增访问范围规则"
    };
    let focus_target = if editing_id.is_some() {
        label.clone()
    } else {
        id.clone()
    };
    let view = cx.new(|_| ZoneProfileFormSheet {
        tx,
        editing_id,
        id,
        label,
        allow_local,
        allow_intranet,
        allow_external,
        allowed_envs,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(460.))
            .overlay_closable(true)
            .title(title)
            .child(view.clone())
    });
}

impl Render for ZoneProfileFormSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let is_edit = self.editing_id.is_some();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("规则标识"))
                    .child(if let Some(eid) = &self.editing_id {
                        div()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(cx.theme().muted)
                            .text_sm()
                            .text_color(muted)
                            .child(eid.clone())
                            .into_any_element()
                    } else {
                        Input::new(&self.id).into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("显示名称"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的网络范围（均不勾选表示不限）"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(
                                Checkbox::new("zp-local")
                                    .label("本机")
                                    .checked(self.allow_local)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_local = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("zp-intranet")
                                    .label("内网")
                                    .checked(self.allow_intranet)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_intranet = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("zp-external")
                                    .label("远端")
                                    .checked(self.allow_external)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_external = *v;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许的环境标签（可选）"),
                    )
                    .child(Input::new(&self.allowed_envs))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("保存后，所有绑定该规则的访问密钥将立即按新范围生效。"),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("zp-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("zp-save")
                            .label(if is_edit {
                                "保存规则"
                            } else {
                                "创建规则"
                            })
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let id = this
                                    .editing_id
                                    .clone()
                                    .unwrap_or_else(|| this.id.read(cx).value().trim().to_string());
                                if id.is_empty()
                                    || !id.chars().all(|ch| {
                                        ch.is_ascii_lowercase()
                                            || ch.is_ascii_digit()
                                            || ch == '-'
                                            || ch == '_'
                                    })
                                {
                                    this.error =
                                        Some("规则标识必填，且仅限小写字母、数字、- 与 _".into());
                                    cx.notify();
                                    return;
                                }
                                let label = this.label.read(cx).value().trim().to_string();
                                let mut allowed_zones = Vec::new();
                                if this.allow_local {
                                    allowed_zones.push(NetworkZone::Local);
                                }
                                if this.allow_intranet {
                                    allowed_zones.push(NetworkZone::Intranet);
                                }
                                if this.allow_external {
                                    allowed_zones.push(NetworkZone::External);
                                }
                                let profile = ZoneProfile {
                                    id,
                                    label,
                                    allowed_zones,
                                    allowed_envs: split_csv(&this.allowed_envs.read(cx).value()),
                                };
                                if this.editing_id.is_some() {
                                    let _ = this.tx.send(Command::UpdateZoneProfile(profile));
                                } else {
                                    let _ = this.tx.send(Command::AddZoneProfile(profile));
                                }
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn network_mode_roundtrip_and_snippets() {
        assert_eq!(network_mode_to_index("system"), 0);
        assert_eq!(network_mode_to_index("custom"), 1);
        assert_eq!(network_mode_to_index("direct"), 2);
        assert_eq!(network_index_to_mode(0), "system");
        assert_eq!(network_index_to_mode(1), "custom");
        assert_eq!(network_index_to_mode(2), "direct");
        assert_eq!(friendly_proxy_source("windows-wininet"), "Windows 系统代理");
        assert_eq!(friendly_proxy_source("fallback"), "配置文件默认代理");
        assert_eq!(friendly_proxy_source("direct"), "直连网络");

        let url = normalize_http_url("127.0.0.1:3625");
        assert_eq!(url, "http://127.0.0.1:3625");
        assert!(gateway_snippet_code(0, &url).contains("http://127.0.0.1:3625/v1"));
        assert!(gateway_snippet_code(1, &url).contains("anthropic.Anthropic"));
        assert!(gateway_snippet_code(2, &url).contains("curl http://127.0.0.1:3625/v1"));
        assert!(gateway_snippet_code(3, &url).contains("client.responses.create"));
        assert!(
            gateway_snippet_code(4, &url)
                .contains("http://127.0.0.1:3625/v1beta/models/claude-sonnet-4-5:generateContent")
        );
    }

    #[core::prelude::v1::test]
    fn web_search_mode_selector_roundtrip() {
        for (idx, mode) in [
            (0, WebSearchMode::Auto),
            (1, WebSearchMode::NativeOnly),
            (2, WebSearchMode::Emulate),
            (3, WebSearchMode::Off),
        ] {
            assert_eq!(web_search_mode_to_index(mode), idx);
            assert_eq!(web_search_index_to_mode(idx), mode);
            assert!(!web_search_mode_description(mode).is_empty());
        }
        assert_eq!(web_search_index_to_mode(99), WebSearchMode::Auto);
    }

    #[core::prelude::v1::test]
    fn visual_network_settings_clicks_probe_url_and_confirmed_save_inside_scroll_column() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let mut emitted = Vec::<Command>::new();
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let (live, mut cmd_rx) = LiveMatrix::new_for_test();
                let (shell, cx) = cx.add_window_view(|_, _| {
                    let mut s = ShellView::new(
                        PageId::Settings(SettingsSection::Network),
                        ThemeMode::Light,
                        false,
                    );
                    s.reduce_motion = true;
                    s.live = Some(live);
                    s
                });
                let cx: &mut VisualTestContext = cx;
                let draw = |cx: &mut VisualTestContext| {
                    cx.run_until_parked();
                    cx.update(|window, cx| {
                        _ = window.draw(cx);
                    });
                };
                // Draw multiple frames inside `scroll_column` (`inside_layer == true`).
                draw(cx);
                draw(cx);

                // Click `自定义代理` (`net-mode-1`) inside scroll_column.
                let custom_btn = cx
                    .debug_bounds("net-mode-1")
                    .expect("custom proxy mode pill");
                cx.simulate_click(custom_btn.center(), gpui_kit::Modifiers::none());
                draw(cx);
                assert!(
                    cx.debug_bounds("net-dirty-hint").is_some()
                        && cx.debug_bounds("net-http-proxy-input").is_some(),
                    "switching to custom mode inside scroll_column must mark dirty & reveal proxy inputs"
                );

                // Enter custom proxy + custom test_url in the window-bound InputStates.
                let net_view = shell.read_with(cx, |s, _| {
                    s.network_view
                        .borrow()
                        .clone()
                        .expect("strong network_view")
                });
                cx.update(|window, cx| {
                    net_view.update(cx, |v, cx| {
                        let inp = v.inputs.as_ref().expect("network inputs initialized");
                        inp.http_proxy.update(cx, |s, cx| {
                            s.set_value("http://127.0.0.1:7897".to_string(), window, cx);
                        });
                        inp.https_proxy.update(cx, |s, cx| {
                            s.set_value("http://127.0.0.1:7897".to_string(), window, cx);
                        });
                        inp.test_url.update(cx, |s, cx| {
                            s.set_value("https://example.com/healthz".to_string(), window, cx);
                        });
                    });
                });
                draw(cx);

                // Click `测试代理连通性` (`net-test-proxy`) inside scroll_column.
                let test_btn = cx
                    .debug_bounds("net-test-proxy")
                    .expect("test proxy button");
                cx.simulate_click(test_btn.center(), gpui_kit::Modifiers::none());
                draw(cx);

                // Click `保存并立即生效` (`net-save-apply`) inside scroll_column.
                let save_btn = cx
                    .debug_bounds("net-save-apply")
                    .expect("save network button");
                cx.simulate_click(save_btn.center(), gpui_kit::Modifiers::none());
                draw(cx);

                // `dirty` MUST remain true before `Update::NetworkConfig` confirms backend save!
                let dirty_before_confirm = net_view.read_with(cx, |v, _| v.dirty);
                assert!(
                    dirty_before_confirm && cx.debug_bounds("net-dirty-hint").is_some(),
                    "dirty must not clear optimistically before Update::NetworkConfig arrives"
                );

                // Deliver `Update::NetworkTestResult(Ok(...))` -> child view re-renders green banner!
                shell.update(cx, |s, cx| {
                    let live = s.live.as_mut().expect("live");
                    live.network_testing = false;
                    live.network_test_result = Some(Ok(NetworkTestResultDto {
                        test_url: "https://example.com/healthz".into(),
                        status: 200,
                        latency_ms: 42,
                        mode: "custom".into(),
                        source: "custom".into(),
                        effective_proxy: Some("http://127.0.0.1:7897".into()),
                    }));
                    cx.notify();
                });
                draw(cx);
                assert!(
                    cx.debug_bounds("net-test-result-ok").is_some(),
                    "Update::NetworkTestResult must invalidate retained NetworkSettingsView"
                );

                // Deliver confirmed `Update::NetworkConfig` -> `dirty` clears cleanly!
                shell.update(cx, |s, cx| {
                    let live = s.live.as_mut().expect("live");
                    live.network_config = NetworkConfigDto {
                        mode: "custom".into(),
                        http_proxy: Some("http://127.0.0.1:7897".into()),
                        https_proxy: Some("http://127.0.0.1:7897".into()),
                        all_proxy: None,
                        no_proxy: String::new(),
                        effective_source: Some("custom".into()),
                        effective_proxy: Some("http://127.0.0.1:7897".into()),
                    };
                    live.network_config_seq = live.network_config_seq.wrapping_add(1);
                    cx.notify();
                });
                draw(cx);
                assert!(
                    !net_view.read_with(cx, |v, _| v.dirty)
                        && cx.debug_bounds("net-dirty-hint").is_none(),
                    "dirty must clear once Update::NetworkConfig confirms save"
                );

                while let Ok(cmd) = cmd_rx.try_recv() {
                    emitted.push(cmd);
                }

                assert!(
                    emitted.iter().any(|c| matches!(
                        c,
                        Command::TestNetworkProxy {
                            config: Some(cfg),
                            test_url: Some(url),
                        } if cfg.mode == "custom"
                            && cfg.http_proxy.as_deref() == Some("http://127.0.0.1:7897")
                            && url == "https://example.com/healthz"
                    )),
                    "expected Command::TestNetworkProxy with custom config & test_url, got: {emitted:?}"
                );
                assert!(
                    emitted.iter().any(|c| matches!(
                        c,
                        Command::SaveNetworkConfig(cfg)
                            if cfg.mode == "custom"
                                && cfg.http_proxy.as_deref() == Some("http://127.0.0.1:7897")
                                && cfg.https_proxy.as_deref() == Some("http://127.0.0.1:7897")
                    )),
                    "expected Command::SaveNetworkConfig with custom config, got: {emitted:?}"
                );
            },
            None,
        );
    }
}
