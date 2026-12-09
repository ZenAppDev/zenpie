//! `desktop::ui`：gpui-kit 渲染层（02-layout.md §2–§5）。
//!
//! 只做「把 [`crate::shell`] 与 [`crate::pages`] 算好的结构画出来」：尺寸与颜色一律来自
//! [`crate::tokens`]，插件不能传像素或 CSS（§3）。交互控件用 gpui-component（开关、复选框、按钮、抽屉），
//! 布局与排版用 gpui 原语，保证深浅双皮肤高对比度与像素级对齐。

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Theme, ThemeMode as KitThemeMode, ThemeTokens, TitleBar,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_decl::{DeclNode, LoadMode};

use crate::federation::{InstanceScope, zone_label};
use crate::pages::{
    Card, Control, DashboardPage, DeclRender, Detail, Drawer, FormSettingsPage, GridCardsPage,
    MasterDetailPage, PageContent, Status, decl_render, demo_capabilities, demo_page,
};
use crate::shell::{CapabilityPlugin, NavModel, NavSection, PageId, template_for, title_for};
use crate::tokens::{Palette, ThemeMode, grid_columns, sidebar_collapsed, size, type_scale};

mod agents;
mod components;
mod hub_drawer;
mod key_sheet;
mod matrix;
mod models;
mod overlays;
mod overview;
mod plugins;
mod settings;
mod state;
mod usage;

/// 保持 `hub_drawer.rs` 兼容路径 `super::live::format_synced_ago` 无需改动。
mod live {
    pub(super) use super::state::format_synced_ago;
}

use components::{
    c, dot, hairline_h, hairline_v, mono, mono_chip, page_header_bar, status_color, text, weight,
};
use state::LiveMatrix;

const BRAND_ICON_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");
const BRAND_ICON_DARK_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-dark-64.png");

/// 将 Alabaster 浅色 / Graphite 深色皮肤完整同步到 `gpui-component` 与 `gpui-base` 全部令牌，
/// 确保主按钮白字、幽灵按钮、输入框、抽屉、标题栏窗口控制按钮在双主题下均保持清晰高对比。
pub fn apply_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    let kit_mode = match mode {
        ThemeMode::Light => KitThemeMode::Light,
        ThemeMode::Dark => KitThemeMode::Dark,
    };
    Theme::change(kit_mode, window, cx);
    let p = mode.palette();
    let white = c(0xFFFFFF);
    let dark_mode = p.is_dark();

    let theme = Theme::global_mut(cx);
    theme.font_size = px(type_scale::BODY.0);
    theme.mono_font_size = px(type_scale::CODE.0);
    theme.radius = px(6.);
    theme.radius_lg = px(10.);

    // 基础画布与文字
    theme.background = c(p.canvas);
    theme.foreground = c(p.text_primary);
    theme.muted = c(p.surface_subtle());
    theme.muted_foreground = c(p.text_secondary);
    theme.border = c(p.hairline);
    theme.input = c(p.border_strong());
    theme.ring = c(p.accent);
    theme.caret = c(p.accent);
    theme.selection = c(p.accent).opacity(if dark_mode { 0.28 } else { 0.20 });

    // 浮层、侧栏、标题栏与列表
    theme.popover = c(p.elevated);
    theme.popover_foreground = c(p.text_primary);
    theme.sidebar = c(p.sidebar);
    theme.sidebar_foreground = c(p.text_primary);
    theme.sidebar_border = c(p.hairline);
    theme.sidebar_accent = c(p.hover);
    theme.sidebar_accent_foreground = c(p.accent_text());
    theme.sidebar_primary = c(p.accent);
    theme.sidebar_primary_foreground = white;
    theme.title_bar = c(p.sidebar);
    theme.title_bar_border = c(p.hairline);
    theme.colors.list = c(p.elevated);
    theme.list_even = c(p.surface_subtle());
    theme.list_head = c(p.surface_subtle());
    theme.list_hover = c(p.hover);
    theme.list_active = c(p.accent).opacity(if dark_mode { 0.16 } else { 0.10 });
    theme.list_active_border = c(p.accent);
    theme.group_box = c(p.elevated);
    theme.group_box_foreground = c(p.text_primary);
    theme.overlay = Hsla::black().opacity(if dark_mode { 0.52 } else { 0.32 });

    // 强调色与主按钮（深浅两套主题均强制纯白前景字，杜绝蓝底黑字）
    theme.primary = c(p.accent);
    theme.primary_hover = c(p.accent_hover());
    theme.primary_active = c(p.accent_active());
    theme.primary_foreground = white;
    theme.button_primary = c(p.accent);
    theme.button_primary_hover = c(p.accent_hover());
    theme.button_primary_active = c(p.accent_active());
    theme.button_primary_foreground = white;

    // 默认按钮与次级/幽灵按钮（显式同步 secondary_foreground 与 button_foreground，杜绝深色黑字）
    theme.button = c(p.elevated);
    theme.button_hover = c(p.hover);
    theme.button_active = c(p.border_strong());
    theme.button_foreground = c(p.text_primary);
    theme.secondary = c(p.surface_subtle());
    theme.secondary_hover = c(p.hover);
    theme.secondary_active = c(p.border_strong());
    theme.secondary_foreground = c(p.text_primary);
    theme.button_secondary = c(p.surface_subtle());
    theme.button_secondary_hover = c(p.hover);
    theme.button_secondary_active = c(p.border_strong());
    theme.button_secondary_foreground = c(p.text_primary);

    // Accent（悬停高亮与幽灵按钮 hover）
    theme.accent = c(p.hover);
    theme.accent_foreground = c(p.text_primary);

    // 语义状态色
    theme.danger = c(p.error);
    theme.danger_hover = c(p.error).opacity(0.88);
    theme.danger_active = c(p.error).opacity(0.76);
    theme.danger_foreground = white;
    theme.button_danger = c(p.error);
    theme.button_danger_hover = c(p.error).opacity(0.88);
    theme.button_danger_active = c(p.error).opacity(0.76);
    theme.button_danger_foreground = white;

    theme.warning = c(p.warn);
    theme.warning_hover = c(p.warn).opacity(0.88);
    theme.warning_active = c(p.warn).opacity(0.76);
    theme.warning_foreground = white;
    theme.button_warning = c(p.warn);
    theme.button_warning_hover = c(p.warn).opacity(0.88);
    theme.button_warning_active = c(p.warn).opacity(0.76);
    theme.button_warning_foreground = white;

    theme.success = c(p.ok);
    theme.success_hover = c(p.ok).opacity(0.88);
    theme.success_active = c(p.ok).opacity(0.76);
    theme.success_foreground = white;
    theme.button_success = c(p.ok);
    theme.button_success_hover = c(p.ok).opacity(0.88);
    theme.button_success_active = c(p.ok).opacity(0.76);
    theme.button_success_foreground = white;

    theme.info = c(p.accent);
    theme.info_hover = c(p.accent_hover());
    theme.info_active = c(p.accent_active());
    theme.info_foreground = white;
    theme.button_info = c(p.accent);
    theme.button_info_hover = c(p.accent_hover());
    theme.button_info_active = c(p.accent_active());
    theme.button_info_foreground = white;

    theme.link = c(p.accent_text());
    theme.link_hover = c(p.accent_text()).opacity(0.85);
    theme.link_active = c(p.accent);

    // 开关、滚动条与标签页
    theme.switch = c(p.border_strong());
    theme.switch_thumb = white;
    theme.scrollbar = Hsla::transparent_black();
    theme.scrollbar_thumb = c(p.text_secondary).opacity(if dark_mode { 0.28 } else { 0.24 });
    theme.scrollbar_thumb_hover = c(p.text_secondary).opacity(if dark_mode { 0.48 } else { 0.42 });
    theme.tab = c(p.sidebar);
    theme.tab_bar = c(p.sidebar);
    theme.tab_active = c(p.elevated);
    theme.tab_foreground = c(p.text_secondary);
    theme.tab_active_foreground = c(p.text_primary);
    theme.table = c(p.elevated);
    theme.table_head = c(p.surface_subtle());
    theme.table_head_foreground = c(p.text_secondary);
    theme.table_hover = c(p.hover);
    theme.table_row_border = c(p.hairline);

    // 一次性从 ThemeColor 同步全部 gpui-base ThemeTokens，绝不出现字段漏同步
    theme.tokens = ThemeTokens::from(&theme.colors);
}

fn nav_icon(page: &PageId, capabilities: &[CapabilityPlugin]) -> IconName {
    match page {
        PageId::Overview => IconName::LayoutDashboard,
        PageId::Models => IconName::Cpu,
        PageId::Agents => IconName::Bot,
        PageId::Plugins => IconName::GalleryVerticalEnd,
        PageId::Usage => IconName::ChartPie,
        PageId::Settings => IconName::Settings,
        PageId::Capability(id) => {
            let slot = capabilities
                .iter()
                .find(|c| &c.plugin_id == id)
                .map(|c| c.slot.as_str());
            match slot {
                Some("mcp") => IconName::Network,
                Some("skills") => IconName::BookOpen,
                _ => IconName::SquareTerminal,
            }
        }
    }
}

/// 主窗口视图：顶部栏 + 左侧导航 + 主内容区。
pub struct ShellView {
    mode: ThemeMode,
    brand_light: Arc<Image>,
    brand_dark: Arc<Image>,
    capabilities: Vec<CapabilityPlugin>,
    nav: NavModel,
    page: PageId,
    drawer: bool,
    load_mode: LoadMode,
    targets_specific: bool,
    agents: Vec<(String, bool)>,
    filter: usize,
    live: Option<LiveMatrix>,
    ota_hint: Option<String>,
    palette_open: bool,
    palette_query: String,
    palette_selected: usize,
    focus_handle: Option<FocusHandle>,
    scope: InstanceScope,
    scope_menu_open: bool,
    zone_filter: usize,
    window_bounds_sub: Option<Subscription>,
    bounds_save_task: Option<Task<()>>,
}

impl std::fmt::Debug for ShellView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellView")
            .field("mode", &self.mode)
            .field("page", &self.page)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl ShellView {
    /// 以起始页面构造。
    pub fn new(page: PageId, mode: ThemeMode, drawer: bool) -> Self {
        let capabilities = demo_capabilities();
        let nav = NavModel::build(&capabilities);
        let brand_light = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_LIGHT_PNG.to_vec(),
        ));
        let brand_dark = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_DARK_PNG.to_vec(),
        ));
        let mut view = Self {
            mode,
            brand_light,
            brand_dark,
            capabilities,
            nav,
            page: PageId::Overview,
            drawer,
            load_mode: LoadMode::Static,
            targets_specific: true,
            agents: Vec::new(),
            filter: 0,
            live: None,
            ota_hint: None,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            focus_handle: None,
            scope: InstanceScope::FederationAll,
            scope_menu_open: false,
            zone_filter: 0,
            window_bounds_sub: None,
            bounds_save_task: None,
        };
        view.goto(page);
        view
    }

    /// 绑定窗口焦点句柄以启用 `⌘K / Ctrl+K` 全局命令面板快捷键。
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus_handle = Some(cx.focus_handle());
        self
    }

    /// 展示启动对账产生的一次性「已更新到 vX.Y.Z」顶栏素净提示（04-cicd-ota.md §5.4）。
    pub fn set_ota_hint(&mut self, hint: Option<String>) {
        self.ota_hint = hint;
    }

    /// 唯一权威的主题切换入口：更新本地色板、同步 `gpui-component` 全局主题并持久化。
    pub(super) fn set_theme(
        &mut self,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        apply_theme(mode, Some(window), cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(super) fn goto(&mut self, page: PageId) {
        if let PageContent::MasterDetail(md) = demo_page(&page, false) {
            self.load_mode = md.detail.load_mode;
            self.targets_specific = md.detail.targets_specific;
            self.agents = md.detail.agents.clone();
        }
        self.page = page;
        if self.page == PageId::Usage
            && let Some(live) = &mut self.live
            && live.provider_quotas.is_none()
            && !live.provider_quotas_loading
        {
            live.provider_quotas_loading = true;
            let _ = live.tx.send(crate::session::Command::RefreshProviderQuotas);
        }
        self.persist_prefs();
    }

    pub(super) fn palette(&self) -> &'static Palette {
        self.mode.palette()
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let left_pad = if cfg!(target_os = "macos") {
            size::MACOS_TRAFFIC_LIGHTS + 8.
        } else {
            14.
        };
        let shortcut = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let (theme_icon, theme_label) = match self.mode {
            ThemeMode::Light => (IconName::Moon, "深色"),
            ThemeMode::Dark => (IconName::Sun, "浅色"),
        };
        let brand_img = match self.mode {
            ThemeMode::Light => self.brand_light.clone(),
            ThemeMode::Dark => self.brand_dark.clone(),
        };

        let has_peers = self.live.as_ref().is_some_and(|l| !l.peers.is_empty());
        let scope_label = if !has_peers {
            "本地".to_string()
        } else {
            match &self.scope {
                InstanceScope::FederationAll => {
                    let peers = self.live.as_ref().map(|l| &l.peers[..]).unwrap_or(&[]);
                    let online = 1 + peers
                        .iter()
                        .filter(|pr| pr.health == zenpie_api::PeerHealth::Online)
                        .count();
                    let total = 1 + peers.len();
                    format!("联邦 · {online}/{total}")
                }
                InstanceScope::Node(id) if id == "local" => "本机网关".to_string(),
                InstanceScope::Node(id) => self
                    .live
                    .as_ref()
                    .and_then(|l| l.peers.iter().find(|pr| &pr.id == id))
                    .map(|pr| format!("{}（{}）", pr.name, zone_label(pr.zone)))
                    .unwrap_or_else(|| id.clone()),
            }
        };
        let live_status = self.live.as_ref().map_or(Status::Ok, |live| live.status);

        // 所有 TitleBar 内的可点击控件必须加 `.occlude()`，防止 Windows WM_NCHITTEST 返回 HTCAPTION 吞掉点击！
        let left_scope = if has_peers {
            div()
                .id("toggle-scope-menu")
                .occlude()
                .flex_none()
                .h(px(26.))
                .px(px(9.))
                .rounded(px(6.))
                .bg(c(p.elevated))
                .border_1()
                .border_color(c(p.hairline))
                .hover(|d| d.bg(c(p.hover)))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dot(p, live_status))
                .child(
                    text(type_scale::SUB, p.text_primary, scope_label)
                        .font_weight(weight(500))
                        .whitespace_nowrap(),
                )
                .child(
                    Icon::new(IconName::ChevronDown)
                        .size(px(12.))
                        .text_color(c(p.text_secondary)),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.scope_menu_open = !this.scope_menu_open;
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div()
                .flex_none()
                .h(px(24.))
                .px(px(8.))
                .rounded(px(999.))
                .bg(c(p.elevated))
                .border_1()
                .border_color(c(p.hairline))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dot(p, live_status))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(weight(500))
                        .text_color(c(p.text_primary))
                        .whitespace_nowrap()
                        .child("本地"),
                )
                .into_any_element()
        };

        let left_zone = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(img(brand_img).size(px(22.)).rounded(px(5.)))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(weight(600))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .child("ZenPie"),
                    ),
            )
            .child(div().h(px(16.)).child(hairline_v(p)))
            .child(left_scope)
            .when_some(
                self.live.as_ref().and_then(|live| live.message.clone()),
                |bar, message| {
                    let msg_color = if live_status == Status::Error {
                        p.error
                    } else {
                        p.text_secondary
                    };
                    bar.child(
                        div().flex_1().min_w_0().overflow_hidden().child(
                            text(type_scale::SUB, msg_color, message)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                    )
                },
            );

        let center_cmd = div()
            .id("open-command-palette")
            .occlude()
            .flex_initial()
            .w(px(340.))
            .min_w(px(180.))
            .max_w(px(400.))
            .h(px(28.))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .rounded(px(7.))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .hover(|d| d.border_color(c(p.border_strong())))
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(13.))
                            .text_color(c(p.text_tertiary())),
                    )
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            "搜索插件、Agent、模型或动作…",
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
            )
            .child(mono_chip(p, shortcut, cx))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.palette_open = !this.palette_open;
                this.palette_query.clear();
                this.palette_selected = 0;
                if let Some(fh) = &this.focus_handle {
                    window.focus(fh, cx);
                }
                cx.notify();
            }));

        let right_zone = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .when_some(self.ota_hint.clone(), |bar, hint| {
                bar.child(
                    div()
                        .id("ota-hint")
                        .occlude()
                        .flex_none()
                        .h(px(26.))
                        .px(px(9.))
                        .rounded(px(6.))
                        .bg(c(p.accent).opacity(if p.is_dark() { 0.16 } else { 0.10 }))
                        .border_1()
                        .border_color(c(p.accent).opacity(0.28))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.accent_text()))
                                .whitespace_nowrap()
                                .child(hint),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.goto(PageId::Settings);
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("toggle-theme")
                    .occlude()
                    .flex_none()
                    .h(px(26.))
                    .px(px(9.))
                    .rounded(px(6.))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .hover(|d| d.bg(c(p.hover)).border_color(c(p.border_strong())))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        Icon::new(theme_icon)
                            .size(px(13.))
                            .text_color(c(p.text_secondary)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(weight(500))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .child(theme_label),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        let next = match this.mode {
                            ThemeMode::Light => ThemeMode::Dark,
                            ThemeMode::Dark => ThemeMode::Light,
                        };
                        this.set_theme(next, window, cx);
                    })),
            );

        // 严守 `flex_1 + min_w_0 + overflow_hidden`，保证右侧窗口最小化/最大化/关闭按钮永不被挤出屏幕
        let content = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .h_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .pr(px(10.))
            .child(left_zone)
            .child(center_cmd)
            .child(right_zone);

        TitleBar::new()
            .h(px(size::TOPBAR_H))
            .pl(px(left_pad))
            .bg(c(p.sidebar))
            .border_b_1()
            .border_color(c(p.hairline))
            .child(content)
    }

    fn sidebar(&self, collapsed: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let width = if collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let mut col = div()
            .w(px(width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .py(px(12.))
            .gap(px(2.))
            .bg(c(p.sidebar))
            .border_r_1()
            .border_color(c(p.hairline));

        let mut rendered_any_section = false;
        for section in [NavSection::Core, NavSection::Capability, NavSection::System] {
            let items: Vec<_> = self.nav.section(section).collect();
            // 02-layout.md §6：独占槽位未激活时，左侧「能力中心」不出现空壳菜单或孤立分割线
            if items.is_empty() {
                continue;
            }
            if rendered_any_section {
                col = col.child(div().px(px(12.)).py(px(8.)).child(hairline_h(p)));
            }
            rendered_any_section = true;

            if section == NavSection::Capability && !collapsed {
                col = col.child(
                    div().px(px(16.)).pb(px(4.)).child(
                        div()
                            .text_size(px(11.))
                            .font_weight(weight(600))
                            .line_height(px(16.))
                            .text_color(c(p.text_tertiary()))
                            .child("能力中心"),
                    ),
                );
            }

            for item in items {
                let active = item.page == self.page;
                let target = item.page.clone();
                let icon = nav_icon(&item.page, &self.capabilities);
                let update_badge = if item.page == PageId::Plugins {
                    self.live
                        .as_ref()
                        .map(|l| l.plugin_update_count())
                        .filter(|&n| n > 0)
                } else {
                    None
                };

                let icon_color = if active {
                    p.accent_text()
                } else {
                    p.text_secondary
                };
                let label_color = if active {
                    if p.is_dark() {
                        p.text_primary
                    } else {
                        p.accent_text()
                    }
                } else {
                    p.text_primary
                };

                let row = div()
                    .id(SharedString::from(format!("nav-{}", item.page.as_key())))
                    .relative()
                    .mx(px(8.))
                    .h(px(34.))
                    .px(px(if collapsed { 0. } else { 10. }))
                    .flex()
                    .items_center()
                    .when(collapsed, |d| d.justify_center())
                    .when(!collapsed, |d| d.justify_between())
                    .gap(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(if p.is_dark() {
                            c(p.accent).opacity(0.16)
                        } else {
                            c(p.elevated)
                        })
                        .border_1()
                        .border_color(if p.is_dark() {
                            c(p.accent).opacity(0.28)
                        } else {
                            c(p.hairline)
                        })
                    })
                    .when(!active, |d| d.hover(|h| h.bg(c(p.hover))))
                    .when(active && !collapsed, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(7.))
                                .bottom(px(7.))
                                .w(px(3.))
                                .rounded_full()
                                .bg(c(p.accent)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .min_w_0()
                            .child(Icon::new(icon).size(px(15.)).text_color(c(icon_color)))
                            .when(!collapsed, |d| {
                                d.child(
                                    text(type_scale::BODY, label_color, item.label.clone())
                                        .when(active, |t| t.font_weight(weight(600)))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                )
                            }),
                    )
                    .when(!collapsed, |d| {
                        d.when_some(update_badge, |d, count| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(999.))
                                    .bg(c(p.accent).opacity(if p.is_dark() { 0.22 } else { 0.12 }))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(weight(600))
                                            .text_color(c(p.accent_text()))
                                            .child(count.to_string()),
                                    ),
                            )
                        })
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.goto(target.clone());
                        this.drawer = false;
                        cx.notify();
                    }));

                col = col.child(row);
            }
        }
        col
    }

    pub(super) fn page_header(&self, title: &str) -> Div {
        let p = self.palette();
        text(type_scale::H1, p.text_primary, title.to_string())
    }

    fn content(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(live) = &self.live {
            return match &self.page {
                PageId::Overview => self.live_overview(live, cx),
                PageId::Models => self.live_models(live, cx),
                PageId::Usage => self.live_usage(live, cx),
                PageId::Settings => self.live_settings(live, cx),
                PageId::Capability(plugin) => self.live_matrix(live, plugin, cx),
                PageId::Plugins => self.live_plugins(live, cx),
                PageId::Agents => self.live_agents(live, cx),
            };
        }
        let content = demo_page(&self.page, self.drawer);
        debug_assert_eq!(
            content.layout(),
            template_for(&self.page, &self.capabilities),
            "页面内容与模板映射不一致"
        );
        let title = title_for(&self.page, &self.nav);
        match content {
            PageContent::MasterDetail(md) => self.master_detail(&title, md, cx).into_any_element(),
            PageContent::GridCards(g) => self.grid_cards(&title, g, window, cx).into_any_element(),
            PageContent::FormSettings(f) => self.form_settings(&title, f, cx).into_any_element(),
            PageContent::Dashboard(d) => self.dashboard(&title, d, cx).into_any_element(),
            PageContent::Unsupported => self.unsupported(&title).into_any_element(),
        }
    }

    pub(super) fn padded(&self) -> Div {
        div()
            .size_full()
            .pt(px(size::CONTENT_PAD.0))
            .px(px(size::CONTENT_PAD.1))
            .flex()
            .flex_col()
    }

    /// 连通分段控件（02-layout.md §1.3）：高对比深浅适配，回调直传 `&mut Window` 支持主题即时生效。
    pub(super) fn segmented(
        &self,
        id: &str,
        options: &[String],
        selected: usize,
        on_select: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let mut track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(c(p.segment_track()))
            .border_1()
            .border_color(c(p.hairline));
        for (i, label) in options.iter().enumerate() {
            let active = i == selected;
            let f = on_select.clone();
            let fg = if active {
                if p.is_dark() {
                    p.text_primary
                } else {
                    p.accent_text()
                }
            } else {
                p.text_secondary
            };
            track = track.child(
                div()
                    .id(SharedString::from(format!("{id}-{i}")))
                    .h(px(26.))
                    .px(px(11.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(c(p.segment_active()))
                            .border_1()
                            .border_color(if p.is_dark() {
                                c(p.border_strong())
                            } else {
                                c(p.hairline)
                            })
                            .shadow_xs()
                    })
                    .when(!active, |d| d.hover(|h| h.bg(c(p.hover).opacity(0.6))))
                    .child(
                        text(type_scale::SUB, fg, label.clone())
                            .when(active, |d| d.font_weight(weight(600)))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        f(this, i, window, cx);
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }

    // ------------------------------------------------------------------ 模板 A：MasterDetail (Demo)

    fn master_detail(
        &self,
        title: &str,
        md: MasterDetailPage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let filters = self.segmented(
            "md-filter",
            &md.filters,
            self.filter,
            |this, i, _, _| this.filter = i,
            cx,
        );
        let mut list = div()
            .w(px(size::MASTER_LIST_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.sidebar))
            .border_r_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(type_scale::GROUP, p.text_primary, title.to_string()))
                            .child(text(type_scale::BODY, p.accent_text(), "+")),
                    )
                    .child(
                        div()
                            .h(px(30.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .bg(c(p.elevated))
                            .border_1()
                            .border_color(c(p.hairline))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                md.search_placeholder.clone(),
                            )),
                    )
                    .child(filters),
            )
            .child(hairline_h(p));
        for (i, row) in md.rows.iter().enumerate() {
            let selected = i == md.selected;
            list = list.child(
                div()
                    .h(px(size::MASTER_ROW_H))
                    .flex()
                    .when(selected, |d| d.bg(c(p.hover)))
                    .child(
                        div()
                            .w(px(size::SELECTED_BAR_W))
                            .h_full()
                            .when(selected, |d| d.bg(c(p.accent))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        text(type_scale::BODY, p.text_primary, row.title.clone())
                                            .font_weight(weight(500))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    )
                                    .child(
                                        text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            row.summary.clone(),
                                        )
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                    ),
                            )
                            .child(dot(p, row.status)),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .child(list)
            .child(self.detail(md.detail, cx))
    }

    fn detail(&self, d: Detail, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let header = div()
            .px(px(size::CONTENT_PAD.1))
            .pt(px(size::CONTENT_PAD.0))
            .pb(px(12.))
            .flex()
            .justify_between()
            .items_start()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(type_scale::H1, p.text_primary, d.title.clone()))
                    .child(mono(p.text_secondary, d.source.clone(), cx)),
            )
            .child(
                Switch::new("detail-enabled")
                    .checked(d.enabled)
                    .label("启用"),
            );
        let tabs = div()
            .px(px(size::CONTENT_PAD.1))
            .flex()
            .gap(px(24.))
            .border_b_1()
            .border_color(c(p.hairline))
            .children(d.tabs.iter().enumerate().map(|(i, t)| {
                div()
                    .pb(px(8.))
                    .when(i == 1, |x| x.border_b_2().border_color(c(p.accent)))
                    .child(text(
                        type_scale::BODY,
                        if i == 1 {
                            p.text_primary
                        } else {
                            p.text_secondary
                        },
                        t.clone(),
                    ))
            }));

        let scope = self.segmented(
            "agent-scope",
            &["全局默认".to_string(), "指定 Agent".to_string()],
            usize::from(self.targets_specific),
            |this, i, _, _| this.targets_specific = i == 1,
            cx,
        );
        let mut grid = div().flex().flex_wrap().gap(px(12.)).w(px(420.));
        for (i, (name, checked)) in self.agents.iter().enumerate() {
            grid = grid.child(
                div().w(px(120.)).child(
                    Checkbox::new(SharedString::from(format!("agent-{i}")))
                        .label(name.clone())
                        .checked(*checked)
                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                            if let Some(a) = this.agents.get_mut(i) {
                                a.1 = *v;
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        let mode = self.segmented(
            "load-mode",
            &[
                "静态常驻 Static".to_string(),
                "动态渐进 Dynamic".to_string(),
            ],
            usize::from(self.load_mode == LoadMode::Dynamic),
            |this, i, _, _| {
                this.load_mode = if i == 1 {
                    LoadMode::Dynamic
                } else {
                    LoadMode::Static
                };
            },
            cx,
        );

        let mut body = div()
            .id("detail-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(size::CONTENT_PAD.1))
            .py(px(size::SECTION_GAP))
            .flex()
            .flex_col()
            .gap(px(12.))
            .max_w(px(760.))
            .child(text(type_scale::GROUP, p.text_primary, "分发给哪些 Agent"))
            .child(scope)
            .when(self.targets_specific, |b| b.child(grid))
            .child(div().py(px(12.)).child(hairline_h(p)))
            .child(text(type_scale::GROUP, p.text_primary, "加载模式"))
            .child(mode)
            .child(text(type_scale::SUB, p.text_secondary, d.load_hint.clone()));
        if !d.decl.is_empty() {
            body = body
                .child(div().py(px(12.)).child(hairline_h(p)))
                .child(text(type_scale::GROUP, p.text_primary, "插件声明"))
                .children(d.decl.iter().map(|n| self.decl_node(n)));
        }
        let footer = div()
            .px(px(size::CONTENT_PAD.1))
            .py(px(12.))
            .flex()
            .justify_end()
            .gap(px(8.))
            .border_t_1()
            .border_color(c(p.hairline))
            .child(Button::new("cancel").label("取消").ghost())
            .child(Button::new("save").label("保存变更").primary());
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.elevated))
            .child(header)
            .child(tabs)
            .child(body)
            .child(footer)
    }

    /// 声明式节点渲染（02-layout.md §5 的 `DeclNodeRenderer` / `UnsupportedNodeBox`）。
    fn decl_node(&self, node: &DeclNode) -> AnyElement {
        let p = self.palette();
        match decl_render(node) {
            DeclRender::KeyValue(label, value) => div()
                .flex()
                .child(div().w(px(size::FORM_LABEL_W)).child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    label,
                )))
                .child(text(type_scale::BODY, p.text_primary, value))
                .into_any_element(),
            DeclRender::Table(columns, rows) => self.table(&columns, &rows).into_any_element(),
            DeclRender::Unsupported => div()
                .h(px(36.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_dashed()
                .border_color(c(p.hairline))
                .bg(c(p.canvas))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "此区域需更新桌面端后显示",
                ))
                .into_any_element(),
            DeclRender::Other(label) => {
                text(type_scale::BODY, p.text_primary, label).into_any_element()
            }
        }
    }

    /// 通用均分对齐表（使用 `flex_1 + min_w_0 + overflow_hidden`，保证表头与数据列等宽对齐）。
    fn table(&self, columns: &[String], rows: &[Vec<String>]) -> impl IntoElement {
        let p = self.palette();
        let row = |cells: &[String], head: bool| {
            div()
                .h(px(size::TABLE_ROW_H))
                .flex()
                .items_center()
                .gap(px(12.))
                .border_b_1()
                .border_color(c(p.hairline))
                .children(cells.iter().map(move |cell| {
                    div().flex_1().min_w_0().overflow_hidden().child(
                        if head {
                            text(type_scale::SUB, p.text_secondary, cell.clone())
                        } else {
                            text(type_scale::BODY, p.text_primary, cell.clone())
                        }
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                }))
        };
        div()
            .flex()
            .flex_col()
            .child(row(columns, true))
            .children(rows.iter().map(move |r| row(r, false)))
    }

    // ------------------------------------------------------------------ 模板 B：GridCards (Demo)

    fn grid_cards(
        &self,
        title: &str,
        g: GridCardsPage,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let width = f32::from(window.viewport_size().width);
        let mut cols = grid_columns(width);
        let mut grid = div().flex().flex_wrap().gap(px(size::GRID_GAP));
        let sidebar = if sidebar_collapsed(width) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let drawer = if g.drawer.is_some() {
            size::DRAWER_W
        } else {
            0.
        };
        let avail = (width - sidebar - drawer - 2. * size::CONTENT_PAD.1).max(320.);
        let card_w = |cols: usize| {
            ((avail - size::GRID_GAP * (cols as f32 - 1.)) / cols as f32).floor() - 1.
        };
        while cols > 1 && card_w(cols) < size::MIN_CARD_W {
            cols -= 1;
        }
        let card_w = card_w(cols);
        for (i, card) in g.cards.iter().enumerate() {
            grid = grid.child(self.card(i, card, card_w, cx));
        }
        let main = self
            .padded()
            .flex_1()
            .gap(px(14.))
            .child(page_header_bar(
                p,
                title.to_string(),
                None,
                Some(
                    Button::new("detect-all")
                        .label("全部检测")
                        .outline()
                        .compact()
                        .into_any_element(),
                ),
            ))
            .child(
                div()
                    .id("grid-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(28.))
                    .child(grid),
            );
        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(g.drawer, |d, drawer| d.child(self.drawer(drawer, cx)))
    }

    fn card(&self, i: usize, card: &Card, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let dims = ["模型", "MCP", "Skills", "指令"];
        div()
            .id(SharedString::from(format!("card-{i}")))
            .w(px(width))
            .px(px(18.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(size::CARD_RADIUS + 2.))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .hover(|d| d.border_color(c(p.border_strong())))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if this.page == PageId::Agents {
                    this.drawer = true;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(text((15., 600, 21.), p.text_primary, card.name.clone()))
                    .child(text(
                        type_scale::SUB,
                        status_color(p, card.status),
                        card.status_text.clone(),
                    )),
            )
            .child(
                mono(p.text_secondary, card.path.clone(), cx)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
            .when(self.page == PageId::Agents, |d| {
                d.child(div().flex().flex_wrap().gap(px(12.)).children(
                    dims.iter().enumerate().map(|(k, dim)| {
                        Checkbox::new(SharedString::from(format!("card-{i}-{k}")))
                            .label(*dim)
                            .checked(card.toggles[k])
                    }),
                ))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().truncate().child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        card.summary.clone(),
                    )))
                    .child(text(type_scale::SUB, p.accent_text(), card.action.clone()).flex_none()),
            )
    }

    fn drawer(&self, d: Drawer, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        div()
            .w(px(size::DRAWER_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.elevated))
            .border_l_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .justify_between()
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(text(type_scale::GROUP, p.text_primary, d.title.clone()))
                            .child(mono(p.text_secondary, d.subtitle.clone(), cx)),
                    )
                    .child(
                        div()
                            .id("close-drawer")
                            .cursor_pointer()
                            .child(text(type_scale::SUB, p.text_secondary, "✕ 关闭"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.drawer = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(text(type_scale::GROUP, p.text_primary, "同步开关与来源"))
                    .children(d.switches.iter().enumerate().map(|(i, (name, on, src))| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                Checkbox::new(SharedString::from(format!("sync-{i}"))).checked(*on),
                            )
                            .child(div().w(px(96.)).child(text(
                                type_scale::BODY,
                                p.text_primary,
                                name.clone(),
                            )))
                            .child(text(type_scale::SUB, p.text_secondary, src.clone()))
                    })),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex_1()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "变更预览（即将修改 2 个文件 · 自动创建还原快照）",
                    ))
                    .children(d.diff.iter().map(|(sign, line)| {
                        let (fg, bg) = match sign {
                            '+' => (p.ok, Some(c(p.ok).opacity(0.10))),
                            '-' => (p.error, Some(c(p.error).opacity(0.10))),
                            _ => (p.text_secondary, None),
                        };
                        div().px(px(6.)).when_some(bg, |d, bg| d.bg(bg)).child(mono(
                            fg,
                            format!("{sign} {line}"),
                            cx,
                        ))
                    })),
            )
            .child(
                div()
                    .p(px(16.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .child(text(type_scale::SUB, p.text_secondary, "历史快照（回滚）▾"))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(Button::new("drawer-cancel").label("取消").ghost())
                            .child(Button::new("drawer-apply").label("应用同步").primary()),
                    ),
            )
    }

    // ------------------------------------------------------------------ 模板 C：FormSettings (Demo)

    fn form_settings(
        &self,
        title: &str,
        f: FormSettingsPage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let mut form = div()
            .w_full()
            .max_w(px(size::FORM_MAX_W))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(size::SECTION_GAP))
            .child(self.page_header(title));
        for (gi, (group, rows)) in f.groups.iter().enumerate() {
            let mut g = div().flex().flex_col().child(
                div()
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(text(type_scale::GROUP, p.text_primary, group.clone())),
            );
            for (ri, row) in rows.iter().enumerate() {
                let id = format!("form-{gi}-{ri}");
                let control: AnyElement = match &row.control {
                    Control::Switch(on) => Switch::new(SharedString::from(id))
                        .checked(*on)
                        .into_any_element(),
                    Control::Segmented(opts, sel) => self
                        .segmented(&id, opts, *sel, |_, _, _, _| {}, cx)
                        .into_any_element(),
                    Control::Text(v) => mono(p.text_primary, v.clone(), cx).into_any_element(),
                };
                g = g.child(
                    div()
                        .py(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .child(div().w(px(size::FORM_LABEL_W)).child(text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    row.label.clone(),
                                )))
                                .child(control),
                        )
                        .child(div().pl(px(size::FORM_LABEL_W)).child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            row.help.clone(),
                        ))),
                );
            }
            form = form.child(g);
        }
        let sticky = (f.dirty > 0).then(|| {
            div()
                .h(px(size::STICKY_BAR_H))
                .w_full()
                .px(px(size::CONTENT_PAD.1))
                .flex()
                .items_center()
                .justify_between()
                .bg(c(p.elevated))
                .border_t_1()
                .border_color(c(p.hairline))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("有 {} 项未保存修改", f.dirty),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(Button::new("form-reset").label("重置").ghost())
                        .child(Button::new("form-save").label("保存").primary()),
                )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("form-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(px(size::CONTENT_PAD.0))
                    .pb(px(28.))
                    .px(px(size::CONTENT_PAD.1))
                    .child(form),
            )
            .children(sticky)
    }

    // ------------------------------------------------------------------ 模板 D：Dashboard (Demo)

    fn dashboard(&self, title: &str, d: DashboardPage, _cx: &App) -> impl IntoElement {
        let p = self.palette();
        let mut metrics = div()
            .flex()
            .py(px(8.))
            .border_b_1()
            .border_color(c(p.hairline));
        for (i, m) in d.metrics.iter().enumerate() {
            metrics = metrics.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(16.))
                    .when(i > 0, |x| x.border_l_1().border_color(c(p.hairline)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::SUB, p.text_secondary, m.label.clone()))
                    .child(text(type_scale::METRIC, p.text_primary, m.value.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(p, m.status))
                            .child(text(type_scale::SUB, p.text_secondary, m.note.clone())),
                    ),
            );
        }
        let max = d.series.iter().copied().fold(f64::MIN, f64::max).max(1.0);
        let chart_h = 140.;
        let bars = div()
            .h(px(chart_h))
            .flex()
            .items_end()
            .gap(px(6.))
            .border_b_1()
            .border_color(c(p.hairline))
            .children(d.series.iter().map(|v| {
                div()
                    .flex_1()
                    .h(px((v / max * f64::from(chart_h - 8.)) as f32))
                    .rounded_t(px(3.))
                    .bg(c(p.accent))
            }));
        self.padded()
            .id("dashboard-scroll")
            .overflow_y_scroll()
            .pb(px(28.))
            .gap(px(size::SECTION_GAP))
            .child(self.page_header(title))
            .child(metrics)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        d.chart_title.clone(),
                    ))
                    .child(bars),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, "最近请求"))
                    .child(self.table(&d.columns, &d.rows)),
            )
    }

    fn unsupported(&self, title: &str) -> impl IntoElement {
        let p = self.palette();
        self.padded()
            .gap(px(12.))
            .child(self.page_header(title))
            .child(text(
                type_scale::BODY,
                p.text_secondary,
                "此页面使用了新版模板，请更新桌面端后查看。",
            ))
    }
}

impl Render for ShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let width = f32::from(window.viewport_size().width);
        let collapsed = sidebar_collapsed(width);
        let _ = cx.theme();
        let mut root = div()
            .id("zenpie-shell-root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(p.canvas))
            .text_color(c(p.text_primary))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let ks = &ev.keystroke;
                let toggle_mod = if cfg!(target_os = "macos") {
                    ks.modifiers.platform
                } else {
                    ks.modifiers.control
                };
                if toggle_mod && ks.key.eq_ignore_ascii_case("k") {
                    this.palette_open = !this.palette_open;
                    this.palette_query.clear();
                    this.palette_selected = 0;
                    cx.notify();
                    return;
                }
                if !this.palette_open {
                    return;
                }
                let all = this.command_palette_items();
                let filtered = state::filter_palette_items(&this.palette_query, &all);
                match ks.key.as_str() {
                    "escape" => {
                        this.palette_open = false;
                        this.palette_query.clear();
                        cx.notify();
                    }
                    "up" => {
                        this.palette_selected = this.palette_selected.saturating_sub(1);
                        cx.notify();
                    }
                    "down" => {
                        if !filtered.is_empty() {
                            this.palette_selected =
                                (this.palette_selected + 1).min(filtered.len() - 1);
                        }
                        cx.notify();
                    }
                    "enter" => {
                        let idx = this.palette_selected.min(filtered.len().saturating_sub(1));
                        if let Some(item) = filtered.get(idx) {
                            this.execute_palette_action(item.action.clone(), window, cx);
                        }
                    }
                    "backspace" => {
                        this.palette_query.pop();
                        this.palette_selected = 0;
                        cx.notify();
                    }
                    _ => {
                        if !ks.modifiers.platform
                            && !ks.modifiers.control
                            && !ks.modifiers.alt
                            && let Some(ch) = &ks.key_char
                        {
                            this.palette_query.push_str(ch);
                            this.palette_selected = 0;
                            cx.notify();
                        }
                    }
                }
            }))
            .child(self.top_bar(cx))
            .when_some(self.remote_scope_banner(cx), |d, banner| d.child(banner))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(self.sidebar(collapsed, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .child(self.content(window, cx)),
                    ),
            )
            .when(self.scope_menu_open, |d| {
                d.child(self.scope_dropdown_overlay(cx))
            })
            .when(self.palette_open, |d| {
                d.child(self.command_palette_overlay(cx))
            });
        if let Some(fh) = &self.focus_handle {
            root = root.track_focus(fh);
        }
        root
    }
}
