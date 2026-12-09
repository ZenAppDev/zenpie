//! `desktop::ui`：gpui-kit 渲染层（02-layout.md §2–§5）。
//!
//! 只做「把 [`crate::shell`] 与 [`crate::pages`] 算好的结构画出来」：尺寸与颜色一律来自
//! [`crate::tokens`]，插件不能传像素或 CSS（§3）。交互控件用 gpui-component（开关、复选框、分段按钮），
//! 布局与排版用 gpui 原语，保证与 Token 精确一致。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Theme, ThemeMode as KitThemeMode, TitleBar};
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

fn c(v: u32) -> Hsla {
    rgb(v).into()
}

fn weight(w: u16) -> FontWeight {
    FontWeight(f32::from(w))
}

fn text(scale: (f32, u16, f32), color: u32, s: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(scale.0))
        .font_weight(weight(scale.1))
        .line_height(px(scale.2))
        .text_color(c(color))
        .child(s.into())
}

fn mono(color: u32, s: impl Into<SharedString>) -> Div {
    text(type_scale::CODE, color, s).font_family("Menlo")
}

fn status_color(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.ok,
        Status::Warn => p.warn,
        Status::Error => p.error,
        Status::Idle => p.text_secondary,
    }
}

fn dot(p: &Palette, s: Status) -> Div {
    div().size(px(8.)).rounded_full().bg(c(status_color(p, s)))
}

fn hairline_h(p: &Palette) -> Div {
    div().h(px(1.)).w_full().bg(c(p.hairline))
}

/// 让 gpui-component 的控件色与 Token 一致：主强调色、边框、开关轨道。
pub fn apply_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    let kit_mode = match mode {
        ThemeMode::Light => KitThemeMode::Light,
        ThemeMode::Dark => KitThemeMode::Dark,
    };
    Theme::change(kit_mode, window, cx);
    let p = mode.palette();
    let theme = Theme::global_mut(cx);
    theme.primary = c(p.accent);
    theme.primary_hover = c(p.accent);
    theme.primary_active = c(p.accent);
    theme.button_primary = c(p.accent);
    theme.button_primary_hover = c(p.accent);
    theme.button_primary_active = c(p.accent);
    theme.ring = c(p.accent);
    theme.switch = c(p.hairline);
    theme.border = c(p.hairline);
    theme.input = c(p.hairline);
    theme.background = c(p.canvas);
    theme.foreground = c(p.text_primary);
    theme.muted_foreground = c(p.text_secondary);
    // 分段控件的选中指示用强调色（02-layout.md §1.1「分段选中指示」）
    theme.accent = c(p.accent).opacity(0.14);
    theme.accent_foreground = c(p.accent);
    // 控件实际读取的是 gpui-base 的 Token（开关、复选框、主按钮），两套都要对齐。
    let tokens = &mut theme.tokens;
    tokens.primary = c(p.accent).into();
    tokens.primary_hover = c(p.accent).into();
    tokens.primary_active = c(p.accent).into();
    tokens.button_primary = c(p.accent).into();
    tokens.button_primary_hover = c(p.accent).into();
    tokens.button_primary_active = c(p.accent).into();
    tokens.ring = c(p.accent).into();
    tokens.border = c(p.hairline).into();
    tokens.input = c(p.hairline).into();
    tokens.background = c(p.canvas).into();
    tokens.foreground = c(p.text_primary).into();
    tokens.muted_foreground = c(p.text_secondary).into();
    tokens.accent = c(p.accent).opacity(0.14).into();
    tokens.accent_foreground = c(p.accent).into();
}

mod hub_drawer;
mod live;
use live::LiveMatrix;

/// 主窗口视图：顶部栏 + 左侧导航 + 主内容区。
#[derive(Debug)]
pub struct ShellView {
    mode: ThemeMode,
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
}

impl ShellView {
    /// 以起始页面构造。
    pub fn new(page: PageId, mode: ThemeMode, drawer: bool) -> Self {
        let capabilities = demo_capabilities();
        let nav = NavModel::build(&capabilities);
        let mut view = Self {
            mode,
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

    fn goto(&mut self, page: PageId) {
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

    fn palette(&self) -> &'static Palette {
        self.mode.palette()
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let left_pad = if cfg!(target_os = "macos") {
            size::MACOS_TRAFFIC_LIGHTS + 8.
        } else {
            16.
        };
        let shortcut = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let theme_label = match self.mode {
            ThemeMode::Light => "深色",
            ThemeMode::Dark => "浅色",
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
                    format!("全部节点（联邦）· {online}/{total} 在线")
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
        let left_scope = if has_peers {
            div()
                .id("toggle-scope-menu")
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .bg(c(p.elevated))
                .border_1()
                .border_color(c(p.hairline))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(text(type_scale::BODY, p.text_primary, scope_label).font_weight(weight(500)))
                .child(dot(
                    p,
                    self.live.as_ref().map_or(Status::Ok, |live| live.status),
                ))
                .child(text(type_scale::SUB, p.text_secondary, "▾"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.scope_menu_open = !this.scope_menu_open;
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(text(type_scale::BODY, p.text_primary, "本地").font_weight(weight(500)))
                .child(dot(
                    p,
                    self.live.as_ref().map_or(Status::Ok, |live| live.status),
                ))
                .into_any_element()
        };
        // TitleBar 在 Windows / Linux 自绘最小化 / 最大化 / 关闭按钮并接管拖动（02-layout.md §2.2）；
        // macOS 上红绿灯由系统绘制，这里只负责避让。
        let content = div()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_between()
            .pr(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(left_scope)
                    .when_some(
                        self.live.as_ref().and_then(|live| live.message.clone()),
                        |bar, message| bar.child(text(type_scale::SUB, p.text_secondary, message)),
                    ),
            )
            .child(
                div()
                    .id("open-command-palette")
                    .w(px(size::COMMAND_BAR_W.1))
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(px(6.))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .cursor_pointer()
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "搜索插件、Agent、模型或动作…",
                    ))
                    .child(text(type_scale::SUB, p.text_secondary, shortcut))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.palette_open = !this.palette_open;
                        this.palette_query.clear();
                        this.palette_selected = 0;
                        if let Some(fh) = &this.focus_handle {
                            window.focus(fh, cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .when_some(self.ota_hint.clone(), |bar, hint| {
                        bar.child(
                            div()
                                .id("ota-hint")
                                .cursor_pointer()
                                .child(text(type_scale::SUB, p.accent, hint))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.goto(PageId::Settings);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .id("toggle-theme")
                            .cursor_pointer()
                            .child(text(type_scale::SUB, p.accent, theme_label))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.mode = match this.mode {
                                    ThemeMode::Light => ThemeMode::Dark,
                                    ThemeMode::Dark => ThemeMode::Light,
                                };
                                apply_theme(this.mode, Some(window), cx);
                                this.persist_prefs();
                                cx.notify();
                            })),
                    ),
            );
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
            .h_full()
            .flex()
            .flex_col()
            .py(px(12.))
            .bg(c(p.sidebar))
            .border_r_1()
            .border_color(c(p.hairline));
        for (i, section) in [NavSection::Core, NavSection::Capability, NavSection::System]
            .into_iter()
            .enumerate()
        {
            if i > 0 {
                col = col.child(div().px(px(12.)).py(px(8.)).child(hairline_h(p)));
            }
            if section == NavSection::Capability && !collapsed {
                col = col.child(div().px(px(16.)).pb(px(4.)).child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "能力中心",
                )));
            }
            for item in self.nav.section(section) {
                let active = item.page == self.page;
                let target = item.page.clone();
                let label = if collapsed {
                    item.glyph.clone()
                } else if item.page == PageId::Plugins {
                    let count = self.live.as_ref().map_or(0, |l| l.plugin_update_count());
                    if count > 0 {
                        format!("{}  {count}", item.label)
                    } else {
                        item.label.clone()
                    }
                } else {
                    item.label.clone()
                };
                col = col.child(
                    div()
                        .id(SharedString::from(format!("nav-{}", item.page.as_key())))
                        .mx(px(8.))
                        .h(px(32.))
                        .px(px(if collapsed { 0. } else { 10. }))
                        .flex()
                        .items_center()
                        .when(collapsed, |d| d.justify_center())
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |d| d.bg(c(p.hover)))
                        .hover(|d| d.bg(c(p.hover)))
                        .child(
                            text(
                                type_scale::BODY,
                                if active { p.accent } else { p.text_primary },
                                label,
                            )
                            .when(active, |d| d.font_weight(weight(600))),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.goto(target.clone());
                            this.drawer = false;
                            cx.notify();
                        })),
                );
            }
        }
        col
    }

    fn page_header(&self, title: &str) -> Div {
        let p = self.palette();
        text(type_scale::H1, p.text_primary, title.to_string()).pb(px(16.))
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
            PageContent::Dashboard(d) => self.dashboard(&title, d).into_any_element(),
            PageContent::Unsupported => self.unsupported(&title).into_any_element(),
        }
    }

    fn padded(&self) -> Div {
        div()
            .size_full()
            .pt(px(size::CONTENT_PAD.0))
            .px(px(size::CONTENT_PAD.1))
            .flex()
            .flex_col()
    }

    /// 连通分段控件（02-layout.md §1.3）：轨道 `bg.hover`，选中段抬升底色 + 强调色文字。
    fn segmented(
        &self,
        id: &str,
        options: &[String],
        selected: usize,
        on_select: impl Fn(&mut Self, usize) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let mut track = div()
            .flex()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(7.))
            .bg(c(p.hover));
        for (i, label) in options.iter().enumerate() {
            let active = i == selected;
            let f = on_select.clone();
            track = track.child(
                div()
                    .id(SharedString::from(format!("{id}-{i}")))
                    .h(px(26.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(c(p.elevated)).shadow_sm())
                    .child(
                        text(
                            type_scale::SUB,
                            if active { p.accent } else { p.text_secondary },
                            label.clone(),
                        )
                        .when(active, |d| d.font_weight(weight(600))),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        f(this, i);
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }

    // ------------------------------------------------------------------ 模板 A：MasterDetail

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
            |this, i| this.filter = i,
            cx,
        );
        let mut list = div()
            .w(px(size::MASTER_LIST_W))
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
                            .child(text(type_scale::BODY, p.accent, "+")),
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
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        text(type_scale::BODY, p.text_primary, row.title.clone())
                                            .font_weight(weight(500)),
                                    )
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        row.summary.clone(),
                                    )),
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
                    .child(mono(p.text_secondary, d.source.clone())),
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
            |this, i| this.targets_specific = i == 1,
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
            |this, i| {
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

    fn table(&self, columns: &[String], rows: &[Vec<String>]) -> impl IntoElement {
        let p = self.palette();
        let row = |cells: &[String], head: bool| {
            div()
                .h(px(size::TABLE_ROW_H))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(c(p.hairline))
                .children(cells.iter().map(move |cell| {
                    div().flex_1().child(if head {
                        text(type_scale::SUB, p.text_secondary, cell.clone())
                    } else {
                        text(type_scale::BODY, p.text_primary, cell.clone())
                    })
                }))
        };
        div()
            .flex()
            .flex_col()
            .child(row(columns, true))
            .children(rows.iter().map(move |r| row(r, false)))
    }

    // ------------------------------------------------------------------ 模板 B：GridCards

    fn grid_cards(
        &self,
        title: &str,
        g: GridCardsPage,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
        // 向下取整并留 1px：分割线等亚像素累计会让「刚好放满」的最后一张卡片换行
        let card_w = |cols: usize| {
            ((avail - size::GRID_GAP * (cols as f32 - 1.)) / cols as f32).floor() - 1.
        };
        // 抽屉打开时主区变窄：单张卡片窄于 MIN_CARD_W 就减列，保证 4 项开关与底行不挤压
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
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_start()
                    .child(self.page_header(title))
                    .child(
                        Button::new("detect-all")
                            .label("全部检测")
                            .outline()
                            .compact(),
                    ),
            )
            .child(div().id("grid-scroll").overflow_y_scroll().child(grid));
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
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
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
                    .child(text((15., 600, 21.), p.text_primary, card.name.clone()))
                    .child(text(
                        type_scale::SUB,
                        status_color(p, card.status),
                        card.status_text.clone(),
                    )),
            )
            .child(mono(p.text_secondary, card.path.clone()))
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
                    .child(div().flex_1().min_w(px(0.)).truncate().child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        card.summary.clone(),
                    )))
                    .child(text(type_scale::SUB, p.accent, card.action.clone()).flex_none()),
            )
    }

    fn drawer(&self, d: Drawer, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        div()
            .w(px(size::DRAWER_W))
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
                            .child(mono(p.text_secondary, d.subtitle.clone())),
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
                            '+' => (p.ok, Some(p.hover)),
                            '-' => (p.error, Some(p.hover)),
                            _ => (p.text_secondary, None),
                        };
                        div()
                            .px(px(6.))
                            .when_some(bg, |d, bg| d.bg(c(bg)))
                            .child(mono(fg, format!("{sign} {line}")))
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

    // ------------------------------------------------------------------ 模板 C：FormSettings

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
                        .segmented(&id, opts, *sel, |_, _| {}, cx)
                        .into_any_element(),
                    Control::Text(v) => mono(p.text_primary, v.clone()).into_any_element(),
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
                    .overflow_y_scroll()
                    .pt(px(size::CONTENT_PAD.0))
                    .px(px(size::CONTENT_PAD.1))
                    .child(form),
            )
            .children(sticky)
    }

    // ------------------------------------------------------------------ 模板 D：Dashboard

    fn dashboard(&self, title: &str, d: DashboardPage) -> impl IntoElement {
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
                    .rounded_t(px(2.))
                    .bg(c(p.accent))
            }));
        self.padded()
            .id("dashboard-scroll")
            .overflow_y_scroll()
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
        self.padded().child(self.page_header(title)).child(text(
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
                let filtered = live::filter_palette_items(&this.palette_query, &all);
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
