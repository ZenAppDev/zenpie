//! Shell overlays: Command Palette (`⌘K / Ctrl+K`), Quick Appearance Popover,
//! Remote Scope Banner, and Multi-Node Federation Scope Dropdown.

use gpui_kit::component::{Icon, IconName};
use zenpie_api::{NetworkZone, PeerHealth, PeerInfo};

use super::components::{
    animate_popover_enter, bounded_scroll_box, c, dot, hairline_h, mono, mono_chip, scaled_rem,
    state_layer_hover, text, weight,
};
use super::state::{PaletteAction, PaletteItem, filter_palette_items};
use super::*;
use crate::session::Command;
use crate::tokens::{
    AccentPreset, AppearanceMode, MAX_TEXT_SCALE, MIN_TEXT_SCALE, ThemePreset, fonts,
    format_text_scale,
};

#[cfg(test)]
fn with_test_selector<E: InteractiveElement>(el: E, selector: impl Fn() -> String + 'static) -> E {
    el.debug_selector(selector)
}

#[cfg(not(test))]
fn with_test_selector<E>(el: E, _selector: impl Fn() -> String + 'static) -> E {
    el
}

impl ShellView {
    /// Build all searchable entries for the `⌘K / Ctrl+K` Command Palette.
    ///
    /// Strictly omits MCP and Skills whenever disabled (`!is_mcp_enabled()` / `!is_skills_enabled()`).
    pub(super) fn command_palette_items(&self) -> Vec<PaletteItem> {
        let mut items = vec![
            PaletteItem {
                title: "总览".into(),
                subtitle: "查看本地服务状态、常用入口与近期运行摘要".into(),
                keywords: "overview dashboard home status".into(),
                action: PaletteAction::Goto(PageId::Overview),
            },
            PaletteItem {
                title: "AI 工具".into(),
                subtitle: "一键同步常用 AI 编程工具的配置，支持变更预览与随时还原".into(),
                keywords: "agents tools sync claude codex opencode pi dsh zed".into(),
                action: PaletteAction::Goto(PageId::Agents),
            },
        ];

        if self.is_mcp_enabled() {
            items.push(PaletteItem {
                title: "工具与技能 · MCP 工具".into(),
                subtitle: "管理内置与外部 MCP 工具、联网搜索源及分配范围".into(),
                keywords: "capability mcp tools search web_search".into(),
                action: PaletteAction::Goto(PageId::Mcp),
            });
        }
        if self.is_skills_enabled() {
            items.push(PaletteItem {
                title: "工具与技能 · 技能库".into(),
                subtitle: "管理本地与云端技能文件，按需分配给各 AI 工具".into(),
                keywords: "capability skills library markdown".into(),
                action: PaletteAction::Goto(PageId::Skills),
            });
        }
        for cap in &self.capabilities {
            if matches!(cap.slot.as_str(), "mcp" | "skills") {
                continue;
            }
            items.push(PaletteItem {
                title: format!("工具与技能 · {}", cap.label),
                subtitle: format!("已启用的扩展能力（{}）", cap.plugin_id),
                keywords: format!("capability {} {}", cap.plugin_id, cap.slot),
                action: PaletteAction::Goto(PageId::Capability(cap.plugin_id.clone())),
            });
        }

        items.extend([
            PaletteItem {
                title: "模型供应商".into(),
                subtitle: "添加与管理各平台账号、API 密钥与可用模型列表".into(),
                keywords: "models providers keys openai anthropic gemini".into(),
                action: PaletteAction::Goto(PageId::Providers),
            },
            PaletteItem {
                title: "路由与限制".into(),
                subtitle: "设置默认模型、名称映射与自动故障切换策略".into(),
                keywords: "routing router strategy fallback alias".into(),
                action: PaletteAction::Goto(PageId::Routing),
            },
            PaletteItem {
                title: "本地网关与密钥".into(),
                subtitle: "查看本地接口地址、签发访问密钥与访问权限".into(),
                keywords: "gateway api keys token access".into(),
                action: PaletteAction::Goto(PageId::Gateway),
            },
            PaletteItem {
                title: "用量与额度".into(),
                subtitle: "查看各平台余额、配额窗口与消耗趋势".into(),
                keywords: "usage quota balance tokens cost metrics".into(),
                action: PaletteAction::Goto(PageId::Usage),
            },
            PaletteItem {
                title: "请求记录".into(),
                subtitle: "查看近期模型调用记录、耗时与返回状态".into(),
                keywords: "requests traces latency inspect".into(),
                action: PaletteAction::Goto(PageId::Requests),
            },
            PaletteItem {
                title: "运行日志".into(),
                subtitle: "查看本地服务的实时运行日志与排查信息".into(),
                keywords: "logs stream tail diagnostics".into(),
                action: PaletteAction::Goto(PageId::Logs),
            },
            PaletteItem {
                title: "插件管理".into(),
                subtitle: "管理已安装扩展与浏览官方及社区插件市场".into(),
                keywords: "plugins market install update rollback uninstall".into(),
                action: PaletteAction::Goto(PageId::Plugins),
            },
            PaletteItem {
                title: "设置 · 外观与字体".into(),
                subtitle: "切换主题风格、强调色、字体、字号缩放与界面动效".into(),
                keywords: "settings appearance theme font scale zoom motion glass".into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::Appearance)),
            },
            PaletteItem {
                title: "设置 · 网络与代理".into(),
                subtitle: "配置系统、自定义或直连代理并测试连通性".into(),
                keywords: "settings network proxy http socks gateway".into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::Network)),
            },
            PaletteItem {
                title: "设置 · 常规与托盘".into(),
                subtitle: "设置开机启动、关闭时隐藏到托盘及服务重启".into(),
                keywords: "settings general tray autostart service".into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::General)),
            },
            PaletteItem {
                title: "设置 · 多设备同步".into(),
                subtitle: "在多台电脑之间安全同步配置与连接其他节点".into(),
                keywords: "settings sync federation peers git".into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::Sync)),
            },
            PaletteItem {
                title: "设置 · 存储与更新".into(),
                subtitle: "查看本地占用空间、清理缓存与检查软件更新".into(),
                keywords: "settings storage cache ota update version".into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::Storage)),
            },
            PaletteItem {
                title: "切换浅色 / 深色模式".into(),
                subtitle: "在当前主题系列的浅色与深色外观间即时切换".into(),
                keywords: "theme dark light toggle mode".into(),
                action: PaletteAction::ToggleTheme,
            },
            PaletteItem {
                title: "放大界面文字".into(),
                subtitle: format!(
                    "当前缩放 {}（Ctrl/Cmd +）",
                    format_text_scale(self.text_scale)
                ),
                keywords: "zoom in larger text scale font".into(),
                action: PaletteAction::ZoomIn,
            },
            PaletteItem {
                title: "缩小界面文字".into(),
                subtitle: format!(
                    "当前缩放 {}（Ctrl/Cmd -）",
                    format_text_scale(self.text_scale)
                ),
                keywords: "zoom out smaller text scale font".into(),
                action: PaletteAction::ZoomOut,
            },
            PaletteItem {
                title: "重置文字缩放为 100%".into(),
                subtitle: "恢复默认排版字号（Ctrl/Cmd 0）".into(),
                keywords: "zoom reset default 100% text scale".into(),
                action: PaletteAction::ZoomReset,
            },
            PaletteItem {
                title: if self.hide_accounts {
                    "显示账号与敏感信息".into()
                } else {
                    "隐藏账号与敏感信息（隐私模式）".into()
                },
                subtitle: "一键遮罩页面中的账号、邮箱与凭据标识，便于录屏或分享".into(),
                keywords: "privacy hide accounts mask eye".into(),
                action: PaletteAction::ToggleHideAccounts,
            },
            PaletteItem {
                title: if self.sidebar_collapsed {
                    "展开左侧导航栏".into()
                } else {
                    "折叠左侧导航栏为图标栏".into()
                },
                subtitle: "在 228px 抽屉与 64px 紧凑图标栏间切换（Ctrl/Cmd B）".into(),
                keywords: "sidebar collapse expand drawer rail".into(),
                action: PaletteAction::ToggleSidebar,
            },
        ]);

        for &preset in ThemePreset::ALL {
            items.push(PaletteItem {
                title: format!("切换主题 · {}", preset.label()),
                subtitle: preset.subtitle().into(),
                keywords: format!(
                    "theme preset {} {} {}",
                    preset.as_key(),
                    preset.label(),
                    preset.subtitle()
                ),
                action: PaletteAction::SetThemePreset(preset),
            });
        }

        if self.live.is_some() {
            items.push(PaletteItem {
                title: "刷新插件市场".into(),
                subtitle: "获取官方与已订阅源的最新插件列表".into(),
                keywords: "refresh plugins market discover".into(),
                action: PaletteAction::RefreshPlugins,
            });
            items.push(PaletteItem {
                title: "检查软件更新".into(),
                subtitle: "检查是否有新版 ZenPie 可用".into(),
                keywords: "check ota update version".into(),
                action: PaletteAction::CheckUpdates,
            });
        }
        items
    }

    pub(super) fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_selected = 0;
        match action {
            PaletteAction::Goto(page) => {
                self.goto(page);
                self.drawer = false;
            }
            PaletteAction::ToggleTheme => {
                let next = if self.palette().is_dark() {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                };
                self.set_theme(next, window, cx);
                return;
            }
            PaletteAction::SetThemePreset(preset) => {
                self.set_theme_preset(preset, window, cx);
                return;
            }
            PaletteAction::ZoomIn => {
                self.step_zoom(1, window, cx);
                return;
            }
            PaletteAction::ZoomOut => {
                self.step_zoom(-1, window, cx);
                return;
            }
            PaletteAction::ZoomReset => {
                self.set_text_scale(1.0, window, cx);
                return;
            }
            PaletteAction::ToggleHideAccounts => {
                self.toggle_hide_accounts(cx);
                return;
            }
            PaletteAction::ToggleSidebar => {
                self.toggle_sidebar_collapsed(cx);
                return;
            }
            PaletteAction::RefreshPlugins => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SyncPlugins {
                        force: true,
                        mark_seen: false,
                    });
                    live.message = Some("正在刷新插件列表…".into());
                }
            }
            PaletteAction::CheckUpdates => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::OtaCheck);
                    live.message = Some(super::state::OTA_CHECKING_MESSAGE.into());
                }
            }
        }
        cx.notify();
    }

    /// `⌘K / Ctrl+K` Command Palette modal overlay with smooth Material 3 entrance.
    pub(super) fn command_palette_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let all = self.command_palette_items();
        let filtered = filter_palette_items(&self.palette_query, &all);
        let selected = self.palette_selected.min(filtered.len().saturating_sub(1));

        let query_display = if self.palette_query.is_empty() {
            "搜索页面、插件、主题或快捷指令（↑↓ 选择，Enter 执行）…".to_string()
        } else {
            self.palette_query.clone()
        };
        let query_color = if self.palette_query.is_empty() {
            p.text_secondary
        } else {
            p.text_primary
        };

        let mut list = bounded_scroll_box("palette-list", 340.).gap(px(2.));

        if filtered.is_empty() {
            list = list.child(div().flex_shrink_0().p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "未找到匹配条目",
            )));
        } else {
            for (idx, item) in filtered.into_iter().enumerate() {
                let is_sel = idx == selected;
                let act = item.action.clone();
                let hover_bg = state_layer_hover(p, is_sel);
                let row_el = div()
                    .id(SharedString::from(format!("palette-item-{idx}")))
                    .flex_shrink_0()
                    .w_full()
                    .min_w_0()
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(12.))
                    .cursor_pointer()
                    .when(is_sel, |d| d.bg(c(p.primary_container)))
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        text(
                            type_scale::BODY,
                            if is_sel {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            },
                            item.title,
                        )
                        .when(is_sel, |d| d.font_weight(weight(600))),
                    )
                    .child(text(
                        type_scale::SUB,
                        if is_sel {
                            p.on_primary_container
                        } else {
                            p.text_secondary
                        },
                        item.subtitle,
                    ))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.execute_palette_action(act.clone(), window, cx);
                    }));
                list = list.child(with_test_selector(row_el, move || {
                    format!("palette-item-{idx}")
                }));
            }
        }

        let card = div()
            .occlude()
            .w(px(560.))
            .p(px(14.))
            .rounded(px(16.))
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_1()
            .border_color(c(p.border_strong()))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .px(px(14.))
                    .py(px(9.))
                    .rounded_full()
                    .bg(c(p.surface_container_high))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .child(
                                Icon::new(IconName::Search)
                                    .size(px(15.))
                                    .text_color(c(p.text_secondary)),
                            )
                            .child(
                                text(type_scale::BODY, query_color, query_display)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    )
                    .child(
                        div()
                            .id("palette-close")
                            .cursor_pointer()
                            .child(mono_chip(p, "Esc", cx))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.palette_open = false;
                                this.palette_query.clear();
                                cx.notify();
                            })),
                    ),
            )
            .child(list);

        div()
            .id("palette-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .pt(px(84.))
            .bg(Hsla::black().opacity(if p.is_dark() { 0.48 } else { 0.24 }))
            .flex()
            .items_start()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.palette_open = false;
                this.palette_query.clear();
                cx.notify();
            }))
            .child(animate_popover_enter(
                card,
                SharedString::from(format!("palette-card-{}", self.overlay_epoch)),
                self.reduce_motion,
            ))
    }

    /// TopBar Quick Appearance Popover: zero-scroll 4×3 theme swatch grid (all 12 themes visible),
    /// single-row 10 circular accent dots, 7 compact font schemes, polarity, and text zoom.
    pub(super) fn appearance_popover_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let dark_preview = p.is_dark();

        let mode_options: Vec<String> = AppearanceMode::ALL
            .iter()
            .map(|m| m.label().to_string())
            .collect();
        let mode_idx = AppearanceMode::ALL
            .iter()
            .position(|&m| m == self.appearance_mode)
            .unwrap_or(1);

        // 4×3 compact swatch grid: all 12 curated themes visible simultaneously with zero scrolling.
        let mut theme_grid = div()
            .id("quick-theme-grid")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.));

        for row_presets in ThemePreset::ALL.chunks(4) {
            let mut row = div().w_full().flex().gap(px(6.));
            for &preset in row_presets {
                let active = self.theme_preset == preset;
                let (shell_rgb, canvas_rgb, pill_rgb) = preset.preview_colors(dark_preview);
                let preview_grad = preset.preview_gradient(dark_preview);
                let hover_bg = state_layer_hover(p, active);
                let mut swatch = div()
                    .h(px(16.))
                    .w_full()
                    .rounded(px(5.))
                    .p(px(2.))
                    .border_1()
                    .border_color(c(p.hairline).opacity(0.55))
                    .flex()
                    .items_center()
                    .gap(px(2.));
                if let Some(grad) = preview_grad {
                    swatch = swatch.bg(linear_gradient(
                        grad.angle_deg,
                        linear_color_stop(c(grad.start_rgb), 0.0),
                        linear_color_stop(c(grad.end_rgb), 1.0),
                    ));
                } else {
                    swatch = swatch.bg(c(shell_rgb));
                }
                swatch = swatch
                    .child(div().w(px(10.)).h(px(5.)).rounded_full().bg(c(pill_rgb)))
                    .child(div().flex_1().h_full().rounded(px(3.)).bg(c(canvas_rgb)));

                let theme_key = preset.as_key();
                let theme_card = div()
                    .id(SharedString::from(format!("quick-theme-{theme_key}")))
                    .flex_1()
                    .min_w_0()
                    .p(px(4.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .bg(if active {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container)
                    })
                    .border_1()
                    .border_color(if active { c(p.accent) } else { c(p.hairline) })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(swatch)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(scaled_rem(11.))
                                    .font_weight(weight(if active { 600 } else { 500 }))
                                    .line_height(scaled_rem(14.))
                                    .text_color(c(if active {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    }))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(preset.label()),
                            )
                            .when(active, |d| {
                                d.child(
                                    Icon::new(IconName::Check)
                                        .size(px(10.))
                                        .text_color(c(p.on_primary_container)),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.set_theme_preset(preset, window, cx);
                    }));
                row = row.child(with_test_selector(theme_card, move || {
                    format!("quick-theme-{theme_key}")
                }));
            }
            theme_grid = theme_grid.child(row);
        }

        let mut accent_row = div().flex().items_center().gap(px(5.));
        for &acc in AccentPreset::ALL {
            let active = self.accent == acc;
            accent_row = accent_row.child(
                div()
                    .id(SharedString::from(format!("quick-accent-{}", acc.as_key())))
                    .size(px(20.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(c(acc.swatch()))
                    .when(active, |d| d.border_2().border_color(c(p.text_primary)))
                    .when(active, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(10.))
                                .text_color(c(0xFFFFFF)),
                        )
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.set_accent(acc, window, cx);
                    })),
            );
        }

        let mut font_scheme_row = div().flex().flex_wrap().items_center().gap(px(5.));
        for &scheme in fonts::FontScheme::ALL {
            let active = scheme.matches(self.ui_font.as_deref(), self.mono_font.as_deref());
            let downloading = self.is_scheme_downloading(scheme);
            let needs_download =
                super::font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts)
                    .is_ok_and(|list| !list.is_empty());
            let hover_bg = state_layer_hover(p, active);
            let pill_family: SharedString = if super::font_store::is_font_installed(
                &self.installed_fonts,
                scheme.resolved_ui_font(),
            ) {
                scheme.resolved_ui_font().into()
            } else {
                fonts::default_ui_font().into()
            };
            font_scheme_row = font_scheme_row.child(
                div()
                    .id(SharedString::from(format!(
                        "quick-font-scheme-{}",
                        scheme.as_key()
                    )))
                    .h(px(22.))
                    .px(px(8.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if active {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container_high)
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .when(downloading, |d| {
                        d.child(Icon::new(IconName::Loader).size(px(10.)).text_color(c(
                            if active {
                                p.on_primary_container
                            } else {
                                p.accent_text
                            },
                        )))
                    })
                    .when(!downloading && needs_download && !active, |d| {
                        d.child(
                            Icon::new(IconName::ArrowDown)
                                .size(px(10.))
                                .text_color(c(p.accent_text)),
                        )
                    })
                    .child(
                        div()
                            .font_family(pill_family)
                            .text_size(scaled_rem(11.5))
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .line_height(scaled_rem(15.))
                            .text_color(c(if active {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            }))
                            .whitespace_nowrap()
                            .child(if downloading {
                                "下载中…"
                            } else {
                                scheme.label()
                            }),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.select_font_scheme(scheme, window, cx);
                    })),
            );
        }

        let can_zoom_out = self.text_scale > MIN_TEXT_SCALE + 0.001;
        let can_zoom_in = self.text_scale < MAX_TEXT_SCALE - 0.001;
        let card = with_test_selector(div(), || "appearance-popover-card".to_string())
            .occlude()
            .w(px(368.))
            .p(px(12.))
            .rounded(px(16.))
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_1()
            .border_color(c(p.border_strong()))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text(type_scale::GROUP, p.text_primary, "外观与配色"))
                    .child(
                        div()
                            .id("quick-appearance-more")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|d| d.bg(state_layer_hover(p, false)))
                            .child(text(type_scale::SUB, p.accent_text(), "全部设置 →"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.appearance_menu_open = false;
                                this.goto(PageId::Settings(SettingsSection::Appearance));
                                cx.notify();
                            })),
                    ),
            )
            .child(self.segmented(
                "quick-appearance-mode",
                &mode_options,
                mode_idx,
                |this, idx, window, cx| {
                    if let Some(&mode) = AppearanceMode::ALL.get(idx) {
                        this.set_appearance_mode(mode, window, cx);
                    }
                },
                cx,
            ))
            .child(theme_grid)
            .child(hairline_h(p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, "强调色"))
                    .child(accent_row),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(text(type_scale::SUB, p.text_secondary, "字体方案"))
                    .child(font_scheme_row),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text(type_scale::SUB, p.text_secondary, "文字缩放"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .id("quick-zoom-out")
                                    .size(px(24.))
                                    .rounded_full()
                                    .bg(c(p.surface_container_high))
                                    .when(can_zoom_out, |d| {
                                        d.cursor_pointer()
                                            .hover(|h| h.bg(state_layer_hover(p, false)))
                                    })
                                    .when(!can_zoom_out, |d| d.opacity(0.45))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::Minus)
                                            .size(px(12.))
                                            .text_color(c(p.text_primary)),
                                    )
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.step_zoom(-1, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("quick-zoom-reset")
                                    .px(px(9.))
                                    .h(px(24.))
                                    .rounded_full()
                                    .bg(c(p.surface_container))
                                    .cursor_pointer()
                                    .hover(|h| h.bg(state_layer_hover(p, false)))
                                    .flex()
                                    .items_center()
                                    .child(mono(
                                        p.text_primary,
                                        format_text_scale(self.text_scale),
                                        cx,
                                    ))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.set_text_scale(1.0, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("quick-zoom-in")
                                    .size(px(24.))
                                    .rounded_full()
                                    .bg(c(p.surface_container_high))
                                    .when(can_zoom_in, |d| {
                                        d.cursor_pointer()
                                            .hover(|h| h.bg(state_layer_hover(p, false)))
                                    })
                                    .when(!can_zoom_in, |d| d.opacity(0.45))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::Plus)
                                            .size(px(12.))
                                            .text_color(c(p.text_primary)),
                                    )
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.step_zoom(1, window, cx);
                                    })),
                            ),
                    ),
            );

        div()
            .id("appearance-popover-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .pt(px(size::TOPBAR_H + 6.))
            .pr(px(14.))
            .flex()
            .items_start()
            .justify_end()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.appearance_menu_open = false;
                cx.notify();
            }))
            .child(animate_popover_enter(
                card,
                SharedString::from(format!("appearance-card-{}", self.overlay_epoch)),
                self.reduce_motion,
            ))
    }

    /// TopBar honest read-only federation node status popover + quick jump to Settings → Sync.
    pub(super) fn federation_status_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let peers = self
            .live
            .as_ref()
            .map(|l| l.peers.clone())
            .unwrap_or_default();
        let (local_url, local_status) = self.gateway_endpoint_and_status();
        let mut menu = div()
            .occlude()
            .w(px(320.))
            .p(px(10.))
            .rounded(px(14.))
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_1()
            .border_color(c(p.border_strong()))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().px(px(10.)).pt(px(2.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "当前连接设备",
            )))
            .child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(c(p.primary_container))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, local_status))
                            .child(
                                text(type_scale::BODY, p.on_primary_container, "本机服务")
                                    .font_weight(weight(600)),
                            ),
                    )
                    .child(mono(p.on_primary_container, local_url, cx)),
            );

        for (zone, heading) in [
            (NetworkZone::Intranet, "内网服务器"),
            (NetworkZone::External, "远程服务器"),
        ] {
            let group: Vec<&PeerInfo> = peers.iter().filter(|pr| pr.zone == zone).collect();
            if group.is_empty() {
                continue;
            }
            menu = menu
                .child(hairline_h(p))
                .child(div().px(px(10.)).pt(px(2.)).child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    heading,
                )));
            for pr in group {
                let st = match pr.health {
                    PeerHealth::Online => Status::Ok,
                    PeerHealth::Degraded => Status::Warn,
                    PeerHealth::Unreachable | _ => Status::Error,
                };
                menu = menu.child(
                    div()
                        .px(px(10.))
                        .py(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(p, st))
                                .child(
                                    text(type_scale::BODY, p.text_primary, pr.name.clone())
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                ),
                        )
                        .child(
                            mono(
                                p.text_secondary,
                                format!("{} · {}", pr.id, zone_label(pr.zone)),
                                cx,
                            )
                            .flex_none(),
                        ),
                );
            }
        }

        menu = menu.child(hairline_h(p)).child(
            div().pt(px(2.)).flex().justify_end().child(
                Button::new("topbar-goto-federation")
                    .label("管理多设备同步与远程服务器")
                    .icon(IconName::Settings2)
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.federation_menu_open = false;
                        this.goto(PageId::Settings(SettingsSection::Sync));
                        cx.notify();
                    })),
            ),
        );

        div()
            .id("federation-overlay-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .pt(px(size::TOPBAR_H + 6.))
            .pl(px(if cfg!(target_os = "macos") {
                size::MACOS_TRAFFIC_LIGHTS + 8.
            } else {
                16.
            }))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.federation_menu_open = false;
                cx.notify();
            }))
            .child(animate_popover_enter(
                menu,
                SharedString::from(format!("federation-card-{}", self.overlay_epoch)),
                self.reduce_motion,
            ))
    }
}

#[cfg(test)]
mod visual_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn scroll(cx: &mut VisualTestContext, pos: Point<Pixels>, dy: f32) {
        cx.simulate_event(ScrollEvent {
            position: pos,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        draw(cx);
    }

    #[core::prelude::v1::test]
    fn visual_appearance_popover_fits_min_window_and_overlays_scroll() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let (view, cx) = cx.add_window_view(|_, _| {
                    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
                    shell.reduce_motion = true;
                    shell.appearance_menu_open = true;
                    shell
                });
                let cx: &mut VisualTestContext = cx;
                let handle = cx.update(|window, _| window.window_handle());
                cx.simulate_window_resize(
                    handle,
                    gpui_kit::size(px(size::MIN_WINDOW.0), px(size::MIN_WINDOW.1)),
                );
                draw(cx);

                let card_bounds = cx
                    .debug_bounds("appearance-popover-card")
                    .expect("appearance popover card bounds");
                assert!(
                    card_bounds.bottom() <= px(size::MIN_WINDOW.1),
                    "appearance popover bottom ({:?}) must fit inside {}px minimum window height",
                    card_bounds.bottom(),
                    size::MIN_WINDOW.1
                );

                let first_theme = cx
                    .debug_bounds("quick-theme-google_light")
                    .expect("first theme tile bounds");
                let last_theme = cx
                    .debug_bounds("quick-theme-sakura_glass")
                    .expect("last theme tile bounds");
                assert!(
                    first_theme.origin.y >= card_bounds.origin.y
                        && last_theme.bottom() <= card_bounds.bottom(),
                    "all 12 themes must be visible simultaneously inside quick appearance card without scrolling \
                     (first={first_theme:?}, last={last_theme:?}, card={card_bounds:?})"
                );

                // Verify the full Settings -> Appearance page also fits inside the minimum window
                // height with zero vertical scrolling when custom fonts drawer is collapsed.
                view.update(cx, |this, cx| {
                    this.appearance_menu_open = false;
                    this.goto(PageId::Settings(SettingsSection::Appearance));
                    cx.notify();
                });
                draw(cx);
                let appearance_content = cx
                    .debug_bounds("appearance-page-content")
                    .expect("appearance page content bounds");
                assert!(
                    appearance_content.bottom() <= px(size::MIN_WINDOW.1),
                    "compact appearance settings page ({:?}) must fit completely inside {}px minimum window height without scrolling",
                    appearance_content.bottom(),
                    size::MIN_WINDOW.1
                );

                // Verify Command Palette list scrolls smoothly via wheel with zero visible scrollbar chrome
                view.update(cx, |this, cx| {
                    this.palette_open = true;
                    cx.notify();
                });
                draw(cx);
                let first_cmd = cx
                    .debug_bounds("palette-item-0")
                    .expect("first command palette item bounds");
                let cmd_y0 = first_cmd.origin.y;
                scroll(cx, first_cmd.center(), -160.);
                let cmd_y_after = cx
                    .debug_bounds("palette-item-0")
                    .expect("first command palette item bounds after scroll")
                    .origin
                    .y;
                assert!(
                    cmd_y_after < cmd_y0,
                    "command palette list must scroll vertically (before={cmd_y0:?}, after={cmd_y_after:?})"
                );

                drop(exec);
            },
            None,
        );
    }

    #[core::prelude::v1::test]
    fn visual_ota_applied_notice_auto_dismisses_and_protects_actionable_hints() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let (view, cx) = cx.add_window_view(|_, _| {
                    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
                    shell.reduce_motion = true;
                    shell.set_ota_hint(Some("已更新到 v0.4.5".into()));
                    shell
                });
                let cx: &mut VisualTestContext = cx;
                draw(cx);

                // Still visible before 8s elapses
                cx.background_executor
                    .advance_clock(APPLIED_NOTICE_AUTO_DISMISS - Duration::from_secs(1));
                draw(cx);
                assert_eq!(
                    view.update(cx, |s, _| s.ota_hint.clone()).as_deref(),
                    Some("已更新到 v0.4.5")
                );

                // Auto-dismisses once the 8s timer fires
                cx.background_executor.advance_clock(Duration::from_secs(2));
                draw(cx);
                assert_eq!(view.update(cx, |s, _| s.ota_hint.clone()), None);

                // If an actionable hint replaces the applied notice, the old timer is cancelled
                // and the actionable hint stays visible indefinitely.
                view.update(cx, |s, cx| {
                    s.set_ota_hint(Some("已更新到 v0.4.5".into()));
                    cx.notify();
                });
                draw(cx);
                view.update(cx, |s, cx| {
                    s.set_ota_hint(Some("更新可用 v0.4.6".into()));
                    cx.notify();
                });
                draw(cx);
                cx.background_executor
                    .advance_clock(APPLIED_NOTICE_AUTO_DISMISS + Duration::from_secs(5));
                draw(cx);
                assert_eq!(
                    view.update(cx, |s, _| s.ota_hint.clone()).as_deref(),
                    Some("更新可用 v0.4.6")
                );

                drop(exec);
            },
            None,
        );
    }

    #[core::prelude::v1::test]
    fn visual_tray_close_and_reopen_keeps_search_inputs_and_retained_subviews_responsive() {
        use crate::matrix::{Capability, MatrixRow};
        use zenpie_api::ProviderCapabilityInfo;
        use zenpie_decl::Assignment;

        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let make_live = || {
                    let (mut live, rx) = LiveMatrix::new_for_test();
                    live.mcp_enabled = true;
                    live.skills_enabled = true;
                    live.provider_capabilities = vec![ProviderCapabilityInfo {
                        plugin_id: "provider-zenmux".into(),
                        provider_id: "zenmux".into(),
                        name: "ZenMux".into(),
                        auth: vec!["api_key".into()],
                        protocols: vec!["openai".into()],
                        ..ProviderCapabilityInfo::default()
                    }];
                    live.rows = vec![MatrixRow {
                        plugin_id: "mcp-hub".into(),
                        capability: Capability::Mcp,
                        assignment: Assignment {
                            id: "context7".into(),
                            label: "Context7".into(),
                            enabled: true,
                            targets: zenpie_decl::Targets::Global,
                            load_mode: LoadMode::Static,
                        },
                    }];
                    (live, rx)
                };

                // 1. First main window: mount ShellView, verify Command Palette text/OTA message,
                //    activate search inputs, then hide/destroy window to simulate close-to-tray.
                let (live1, _rx1) = make_live();
                let win1 = cx.open_window(
                    gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
                    move |_, _| {
                        let mut s = ShellView::new(PageId::Providers, ThemeMode::Light, false);
                        s.reduce_motion = true;
                        s.live = Some(live1);
                        s
                    },
                );
                {
                    let mut vcx1 = VisualTestContext::from_window(win1.into(), cx);
                    draw(&mut vcx1);

                    // Verify Command Palette subtitle & unified OTA_CHECKING_MESSAGE
                    win1.update(&mut vcx1, |shell, window, cx| {
                        let items = shell.command_palette_items();
                        let net_item = items
                            .iter()
                            .find(|i| {
                                i.action
                                    == state::PaletteAction::Goto(PageId::Settings(
                                        SettingsSection::Network,
                                    ))
                            })
                            .expect("network palette item");
                        assert_eq!(net_item.subtitle, "配置系统、自定义或直连代理并测试连通性");

                        shell.execute_palette_action(
                            state::PaletteAction::CheckUpdates,
                            window,
                            cx,
                        );
                        assert_eq!(
                            shell.live.as_ref().and_then(|l| l.message.as_deref()),
                            Some(state::OTA_CHECKING_MESSAGE)
                        );
                    })
                    .expect("win1 palette check");

                    // Type into Providers search in Window 1
                    let psearch1 = vcx1
                        .debug_bounds("provider-search-bar")
                        .expect("win1 provider search bar");
                    vcx1.simulate_click(psearch1.center(), gpui_kit::Modifiers::none());
                    draw(&mut vcx1);
                    vcx1.simulate_keystrokes("oldwin");
                    draw(&mut vcx1);

                    // Navigate to MCP and activate MCP search in Window 1
                    let _ = win1.update(&mut vcx1, |shell, _, cx| {
                        shell.navigate_to(PageId::Mcp, cx);
                    });
                    draw(&mut vcx1);
                    let mtrig1 = vcx1
                        .debug_bounds("matrix-search-trigger")
                        .expect("win1 mcp search trigger");
                    vcx1.simulate_click(mtrig1.center(), gpui_kit::Modifiers::none());
                    draw(&mut vcx1);
                    vcx1.simulate_keystrokes("oldmcp");
                    draw(&mut vcx1);

                    // Simulate close-to-tray: flush & tear down Window 1 completely.
                    let _ = win1.update(&mut vcx1, |shell, window, cx| {
                        let _ = shell.prepare_hide_to_tray(window);
                        window.remove_window();
                        let _ = cx;
                    });
                    vcx1.run_until_parked();
                }

                // 2. Reopen a brand-new main window in the SAME App (`TestAppContext`)!
                let (live2, _rx2) = make_live();
                let win2 = cx.open_window(
                    gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
                    move |_, _| {
                        let mut s = ShellView::new(PageId::Providers, ThemeMode::Light, false);
                        s.reduce_motion = true;
                        s.live = Some(live2);
                        s
                    },
                );
                let mut vcx2 = VisualTestContext::from_window(win2.into(), cx);
                draw(&mut vcx2);

                // Providers search in reopened Window 2 starts clean and responds to keystrokes!
                let initial_q = win2
                    .read_with(&vcx2, |s, _| {
                        s.models_ui.borrow().provider_search_query.clone()
                    })
                    .expect("read win2 initial query");
                assert_eq!(initial_q, "");
                let psearch2 = vcx2
                    .debug_bounds("provider-search-bar")
                    .expect("win2 provider search bar");
                vcx2.simulate_click(psearch2.center(), gpui_kit::Modifiers::none());
                draw(&mut vcx2);
                vcx2.simulate_keystrokes("zenmux");
                draw(&mut vcx2);
                let updated_q = win2
                    .read_with(&vcx2, |s, _| {
                        s.models_ui.borrow().provider_search_query.clone()
                    })
                    .expect("read win2 updated query");
                assert_eq!(
                    updated_q, "zenmux",
                    "reopened main window must bind Providers InputState to new Window/ShellView"
                );

                // MCP search in reopened Window 2 also responds to click + keystrokes!
                let _ = win2.update(&mut vcx2, |shell, _, cx| {
                    shell.navigate_to(PageId::Mcp, cx);
                });
                draw(&mut vcx2);
                let mtrig2 = vcx2
                    .debug_bounds("matrix-search-trigger")
                    .expect("win2 mcp search trigger");
                vcx2.simulate_click(mtrig2.center(), gpui_kit::Modifiers::none());
                draw(&mut vcx2);
                assert!(vcx2.debug_bounds("matrix-search-active").is_some());
                vcx2.simulate_keystrokes("context7");
                draw(&mut vcx2);
                let mcp_q = win2
                    .read_with(&vcx2, |s, _| s.matrix_search_query(Capability::Mcp))
                    .expect("read win2 mcp query");
                assert_eq!(
                    mcp_q, "context7",
                    "reopened main window must bind MCP search InputState to new Window"
                );

                // Verify FlowCanvasView mounts strongly on Requests and drops to None on page exit (0% idle GPU/CPU).
                let _ = win2.update(&mut vcx2, |shell, _, cx| {
                    shell.navigate_to(PageId::Requests, cx);
                });
                draw(&mut vcx2);
                assert!(
                    win2.read_with(&vcx2, |s, _| s.flow_canvas_view.borrow().is_some())
                        .expect("read flow_canvas_view on Requests"),
                    "FlowCanvasView must be held strongly while on PageId::Requests"
                );
                let _ = win2.update(&mut vcx2, |shell, _, cx| {
                    shell.navigate_to(PageId::Overview, cx);
                });
                draw(&mut vcx2);
                assert!(
                    win2.read_with(&vcx2, |s, _| s.flow_canvas_view.borrow().is_none())
                        .expect("read flow_canvas_view after leaving Requests"),
                    "FlowCanvasView must drop immediately upon leaving PageId::Requests"
                );
            },
            None,
        );
    }
}
