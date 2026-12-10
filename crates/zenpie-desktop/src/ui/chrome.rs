//! 顶栏（常驻「本机 ▾ / 🌐 远程服务器 ▾」工作区切换胶囊）、远程工作区细横幅与侧栏导航。

use gpui_kit::component::{Icon, IconName, TitleBar};

use super::components::{c, dot, mono, scaled_rem, text, weight};
use super::motion::{animate_rail_width, animate_subnav_reveal, state_layer_hover};
use super::overlays::with_test_selector;
use super::*;
use crate::pages::Status;
use crate::session::{Command, WorkspaceTarget};
use crate::shell::{
    CapabilityPlugin, NavGroup, NavGroupId, NavItem, NavNode, NavSection, PageId, SettingsSection,
};
use crate::tokens::{size, type_scale};

fn nav_group_icon(group: NavGroupId) -> IconName {
    match group {
        NavGroupId::Capabilities => IconName::Frame,
        NavGroupId::ModelsGateway => IconName::Cpu,
        NavGroupId::Insights => IconName::ChartPie,
        NavGroupId::Settings => IconName::Settings,
    }
}

fn nav_icon(page: &PageId, capabilities: &[CapabilityPlugin]) -> IconName {
    match page {
        PageId::Overview => IconName::LayoutDashboard,
        PageId::Agents => IconName::Bot,
        PageId::Mcp => IconName::Network,
        PageId::Skills => IconName::BookOpen,
        PageId::Providers => IconName::Cpu,
        PageId::Routing => IconName::Replace,
        PageId::Gateway => IconName::Globe,
        PageId::Usage => IconName::ChartPie,
        PageId::Requests => IconName::FileText,
        PageId::Logs => IconName::SquareTerminal,
        PageId::Plugins => IconName::GalleryVerticalEnd,
        PageId::Settings(SettingsSection::Appearance) => IconName::Palette,
        PageId::Settings(SettingsSection::Network) => IconName::Globe,
        PageId::Settings(SettingsSection::General) => IconName::Settings2,
        PageId::Settings(SettingsSection::Sync) => IconName::RefreshCw,
        PageId::Settings(SettingsSection::Storage) => IconName::HardDrive,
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

impl ShellView {
    /// 聚焦在远程服务器时显示在工作区顶部的 28px 轻量横幅（带一键「切回本机」按钮）。
    pub(in crate::ui) fn remote_workspace_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let remote_name = self.active_remote_label()?;
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let zone_suffix = self
            .live
            .as_ref()
            .and_then(|l| l.active_remote_server())
            .map(|s| match s.latency_ms {
                Some(ms) => format!("（{} · {} ms）", zone_label(s.zone), ms),
                None => format!("（{}）", zone_label(s.zone)),
            })
            .unwrap_or_default();

        Some(
            with_test_selector(div(), || "remote-workspace-banner".to_string())
                .w_full()
                .h(px(size::REMOTE_BANNER_H))
                .px(px(14.))
                .bg(c(p.info_soft))
                .border_b_1()
                .border_color(c(p.info).opacity(0.24))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(Icon::new(IconName::Globe).size(px(13.)).text_color(c(p.info)))
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.info))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(format!(
                                    "当前正在操作远程服务器：{remote_name}{zone_suffix}，修改将直接在该服务器生效"
                                )),
                        ),
                )
                .child(
                    with_test_selector(
                        div()
                            .id("remote-banner-back-local")
                            .flex_none()
                            .h(px(21.))
                            .px(px(9.))
                            .rounded(px(size::COMPACT_CONTROL_RADIUS))
                            .bg(c(p.canvas))
                            .border_1()
                            .border_color(c(p.info).opacity(0.32))
                            .hover(move |d| d.bg(hover_bg))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(scaled_rem(11.5))
                                    .font_weight(weight(600))
                                    .text_color(c(p.info))
                                    .whitespace_nowrap()
                                    .child("切回本机"),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let Some(live) = &this.live {
                                    let _ = live.tx.send(Command::SelectWorkspaceScope(
                                        WorkspaceTarget::Local,
                                    ));
                                }
                                cx.notify();
                            })),
                        || "remote-banner-back-local".to_string(),
                    ),
                )
                .into_any_element(),
        )
    }

    pub(in crate::ui) fn top_bar(
        &self,
        effective_collapsed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let left_pad = if cfg!(target_os = "macos") {
            size::MACOS_TRAFFIC_LIGHTS + 8.
        } else {
            12.
        };
        let shortcut = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let brand_img = if p.is_dark() {
            self.brand_dark.clone()
        } else {
            self.brand_light.clone()
        };
        let hover_bg = state_layer_hover(p, false);
        let live_status = self.live.as_ref().map_or(Status::Ok, |live| live.status);
        let remote_label = self.active_remote_label();
        let is_remote = remote_label.is_some();

        let sidebar_toggle = div()
            .id("toggle-sidebar-rail")
            .occlude()
            .flex_none()
            .size(px(30.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .cursor_pointer()
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(if effective_collapsed {
                    IconName::PanelLeftOpen
                } else {
                    IconName::PanelLeftClose
                })
                .size(px(16.))
                .text_color(c(p.text_secondary)),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.toggle_sidebar_collapsed(cx);
            }));

        // 常驻工作区切换胶囊（`[● 本机 ▾]` vs `[🌐 <服务器名> · 远程 ▾]`），带 `.occlude()` 保证 Windows 标题栏命中
        let pill_bg = if is_remote {
            c(p.info_soft)
        } else if self.federation_menu_open {
            c(p.primary_container)
        } else if p.is_translucent() {
            c(p.surface_container_high).opacity(0.76)
        } else {
            c(p.surface_container_high)
        };
        let pill_fg = if is_remote {
            p.info
        } else if self.federation_menu_open {
            p.on_primary_container
        } else {
            p.text_primary
        };
        let pill_label = match remote_label {
            Some(name) => format!("{name} · 远程"),
            None => "本机".into(),
        };

        let workspace_pill = with_test_selector(
            div()
                .id("topbar-workspace-pill")
                .occlude()
                .flex_none()
                .h(px(28.))
                .px(px(10.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(pill_bg)
                .when(is_remote, |d| {
                    d.border_1().border_color(c(p.info).opacity(0.32))
                })
                .hover(move |d| d.bg(hover_bg))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(if is_remote {
                    Icon::new(IconName::Globe)
                        .size(px(13.))
                        .text_color(c(p.info))
                        .into_any_element()
                } else {
                    dot(p, live_status).into_any_element()
                })
                .child(
                    text(type_scale::SUB, pill_fg, pill_label)
                        .font_weight(weight(600))
                        .whitespace_nowrap(),
                )
                .child(
                    Icon::new(IconName::ChevronDown)
                        .size(px(12.))
                        .text_color(c(if is_remote { p.info } else { p.text_secondary })),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.appearance_menu_open = false;
                    this.palette_open = false;
                    this.federation_menu_open = !this.federation_menu_open;
                    this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                    if this.federation_menu_open
                        && let Some(live) = &this.live
                    {
                        let _ = live.tx.send(Command::RefreshWorkspaceServers);
                    }
                    cx.notify();
                })),
            || "topbar-workspace-pill".to_string(),
        );

        let left_zone = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(sidebar_toggle)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(img(brand_img).size(px(22.)).rounded(px(6.)))
                    .child(
                        div()
                            .text_size(scaled_rem(15.5))
                            .font_weight(weight(600))
                            .line_height(scaled_rem(20.))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .child("ZenPie"),
                    ),
            )
            .child(workspace_pill)
            .when_some(
                self.live.as_ref().and_then(|live| live.message.clone()),
                |bar, message| {
                    let msg_color = if live_status == Status::Error {
                        p.error
                    } else {
                        p.text_secondary
                    };
                    bar.child(
                        div().flex_1().min_w_0().pl(px(4.)).overflow_hidden().child(
                            text(type_scale::SUB, msg_color, message)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                    )
                },
            );

        let search_bg = if p.is_translucent() {
            c(p.canvas).opacity(if p.is_dark() { 0.56 } else { 0.72 })
        } else {
            c(p.surface_container_high)
        };
        let center_cmd = div()
            .id("open-command-palette")
            .occlude()
            .flex_initial()
            .w(px(360.))
            .min_w(px(200.))
            .max_w(px(size::COMMAND_BAR_W.1))
            .h(px(30.))
            .px(px(12.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .bg(search_bg)
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(13.5))
                            .text_color(c(p.text_secondary)),
                    )
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            "搜索页面、工具、主题或粘贴配对码…",
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
            )
            .child(mono(p.text_tertiary, shortcut, cx).whitespace_nowrap())
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.appearance_menu_open = false;
                this.federation_menu_open = false;
                this.palette_open = !this.palette_open;
                this.palette_query.clear();
                this.palette_selected = 0;
                this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                if let Some(fh) = &this.focus_handle {
                    window.focus(fh, cx);
                }
                cx.notify();
            }));

        let privacy_bg = if self.hide_accounts {
            c(p.primary_container)
        } else {
            Hsla::transparent_black()
        };
        let privacy_fg = if self.hide_accounts {
            p.on_primary_container
        } else {
            p.text_secondary
        };

        let appearance_btn_bg = if self.appearance_menu_open {
            c(p.primary_container)
        } else if p.is_translucent() {
            c(p.canvas).opacity(if p.is_dark() { 0.45 } else { 0.65 })
        } else {
            c(p.surface_container_high)
        };
        let appearance_btn_fg = if self.appearance_menu_open {
            p.on_primary_container
        } else {
            p.text_primary
        };

        let right_zone = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(6.))
            .when_some(self.ota_hint.clone(), |bar, hint| {
                bar.child(
                    div()
                        .id("ota-hint")
                        .occlude()
                        .flex_none()
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .bg(c(p.primary_container))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.on_primary_container))
                                .whitespace_nowrap()
                                .child(hint),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if state::dismiss_applied_ota_hint(&mut this.ota_hint) {
                                this.ota_hint_dismiss_task = None;
                                this.ota_hint_dismiss_pending = false;
                            }
                            this.goto(PageId::Settings(SettingsSection::Storage));
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("toggle-hide-accounts")
                    .occlude()
                    .flex_none()
                    .size(px(30.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .bg(privacy_bg)
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(if self.hide_accounts {
                            IconName::EyeOff
                        } else {
                            IconName::Eye
                        })
                        .size(px(15.))
                        .text_color(c(privacy_fg)),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.toggle_hide_accounts(cx);
                    })),
            )
            .child(
                div()
                    .id("toggle-appearance-menu")
                    .occlude()
                    .flex_none()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .bg(appearance_btn_bg)
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(if self.theme_preset.is_translucent() {
                            IconName::Palette
                        } else if p.is_dark() {
                            IconName::Moon
                        } else {
                            IconName::Sun
                        })
                        .size(px(14.))
                        .text_color(c(appearance_btn_fg)),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(appearance_btn_fg))
                            .whitespace_nowrap()
                            .child(self.theme_preset.label()),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.palette_open = false;
                        this.federation_menu_open = false;
                        this.appearance_menu_open = !this.appearance_menu_open;
                        this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                        cx.notify();
                    })),
            );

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
            .bg(Hsla::transparent_black())
            .child(content)
    }

    fn nav_leaf_pill(
        &self,
        item: &NavItem,
        collapsed: bool,
        is_child: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let active = item.page == self.page;
        let target = item.page.clone();
        let icon = nav_icon(&item.page, &self.capabilities);
        let update_count = if item.page == PageId::Plugins {
            self.live
                .as_ref()
                .map(|l| l.plugin_update_count())
                .filter(|&n| n > 0)
        } else {
            None
        };

        let fg = if active {
            p.on_primary_container
        } else if is_child {
            p.text_secondary
        } else {
            p.text_primary
        };
        let icon_fg = if active {
            p.on_primary_container
        } else {
            p.text_secondary
        };
        let hover_bg = state_layer_hover(p, active);
        let row_h = if is_child { 31. } else { 35. };

        div()
            .id(SharedString::from(format!("nav-{}", item.page.as_key())))
            .mx(px(if collapsed {
                10.
            } else if is_child {
                0.
            } else {
                10.
            }))
            .h(px(row_h))
            .px(px(if collapsed { 0. } else { 11. }))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .cursor_pointer()
            .flex()
            .items_center()
            .when(collapsed, |d| d.justify_center())
            .when(!collapsed, |d| d.justify_between())
            .gap(px(8.))
            .when(active, |d| d.bg(c(p.primary_container)))
            .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_w_0()
                    .when(!is_child || collapsed, |d| {
                        d.child(Icon::new(icon).size(px(16.)).text_color(c(icon_fg)))
                    })
                    .when(!collapsed, |d| {
                        let scale = if is_child {
                            type_scale::SUB
                        } else {
                            type_scale::BODY
                        };
                        d.child(
                            text(scale, fg, item.label.clone())
                                .font_weight(weight(if active { 600 } else { 500 }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                    }),
            )
            .when(!collapsed, |d| {
                d.when_some(update_count, |d, count| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(600))
                            .text_color(c(if active {
                                p.on_primary_container
                            } else {
                                p.accent_text
                            }))
                            .child(count.to_string()),
                    )
                })
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.goto(target.clone());
                this.drawer = false;
                cx.notify();
            }))
            .into_any_element()
    }

    fn nav_group_block(
        &self,
        group: &NavGroup,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let has_active_child = group.contains_page(&self.page);
        let group_id = group.id;
        let default_target = group.default_page.clone();
        let expanded = self.expanded_groups.contains(&group_id);
        let hover_bg = state_layer_hover(p, has_active_child && collapsed);

        if collapsed {
            let fg = if has_active_child {
                p.on_primary_container
            } else {
                p.text_secondary
            };
            return div()
                .id(SharedString::from(format!(
                    "nav-group-{}",
                    group_id.as_key()
                )))
                .mx(px(10.))
                .h(px(35.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .when(has_active_child, |d| d.bg(c(p.primary_container)))
                .when(!has_active_child, move |d| d.hover(move |h| h.bg(hover_bg)))
                .child(
                    Icon::new(nav_group_icon(group_id))
                        .size(px(16.))
                        .text_color(c(fg)),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.goto(default_target.clone());
                    this.drawer = false;
                    cx.notify();
                }))
                .into_any_element();
        }

        let parent_fg = if has_active_child && !expanded {
            p.on_primary_container
        } else {
            p.text_primary
        };
        let parent_icon_fg = if has_active_child && !expanded {
            p.on_primary_container
        } else {
            p.text_secondary
        };

        let header_row = div()
            .id(SharedString::from(format!(
                "nav-group-{}",
                group_id.as_key()
            )))
            .mx(px(10.))
            .h(px(35.))
            .px(px(11.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .when(has_active_child && !expanded, |d| {
                d.bg(c(p.primary_container))
            })
            .when(!(has_active_child && !expanded), move |d| {
                d.hover(move |h| h.bg(hover_bg))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_w_0()
                    .child(
                        Icon::new(nav_group_icon(group_id))
                            .size(px(16.))
                            .text_color(c(parent_icon_fg)),
                    )
                    .child(
                        text(type_scale::BODY, parent_fg, group.label.clone())
                            .font_weight(weight(if has_active_child { 600 } else { 500 }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            )
            .child(
                Icon::new(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px(13.))
                .text_color(c(parent_icon_fg)),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if group_id == NavGroupId::Settings && !this.expanded_groups.contains(&group_id) {
                    this.goto(default_target.clone());
                    this.drawer = false;
                    cx.notify();
                } else {
                    this.toggle_nav_group(group_id, cx);
                }
            }));

        let mut wrapper = div().flex().flex_col().gap(px(2.)).child(header_row);
        if expanded {
            let epoch = self.group_anim_epochs.get(&group_id).copied().unwrap_or(0);
            let sub_list = div()
                .ml(px(24.))
                .mr(px(10.))
                .pl(px(10.))
                .py(px(2.))
                .border_l_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(
                    group
                        .children
                        .iter()
                        .map(|child| self.nav_leaf_pill(child, false, true, cx)),
                );
            wrapper = wrapper.child(animate_subnav_reveal(
                sub_list,
                SharedString::from(format!("nav-sub-{}-{epoch}", group_id.as_key())),
                self.reduce_motion,
            ));
        }
        wrapper.into_any_element()
    }

    pub(in crate::ui) fn sidebar(
        &self,
        effective_collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let target_w = if effective_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let prev_w = if self.sidebar_prev_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };

        let mut main_list = div()
            .id("sidebar-nav-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(3.));

        let mut prev_section: Option<NavSection> = None;
        for node in self.nav.main_nodes() {
            let sec = node.section();
            if prev_section != Some(sec) {
                if prev_section.is_some() {
                    main_list = main_list.child(div().h(px(6.)));
                }
                if !effective_collapsed && let Some(heading) = sec.heading() {
                    main_list = main_list.child(
                        div().px(px(22.)).pt(px(2.)).pb(px(3.)).child(
                            div()
                                .text_size(scaled_rem(11.5))
                                .font_weight(weight(500))
                                .line_height(scaled_rem(16.))
                                .text_color(c(p.text_tertiary))
                                .child(heading),
                        ),
                    );
                }
                prev_section = Some(sec);
            }
            main_list = main_list.child(match node {
                NavNode::Item(item) => self.nav_leaf_pill(item, effective_collapsed, false, cx),
                NavNode::Group(group) => self.nav_group_block(group, effective_collapsed, cx),
            });
        }

        let (_, gw_status) = self.gateway_endpoint_and_status();
        let hover_bg = state_layer_hover(p, false);
        let is_remote = self.active_remote_label().is_some();
        let gw_alert_pill = (gw_status != Status::Ok).then(|| {
            let alert_text = match gw_status {
                Status::Warn => "运行受限",
                Status::Error => {
                    if is_remote {
                        "当前服务器未连接"
                    } else {
                        "本地服务未连接"
                    }
                }
                Status::Idle => "正在连接…",
                Status::Ok => "",
            };
            let pill_bg = if p.is_translucent() {
                c(p.canvas).opacity(if p.is_dark() { 0.45 } else { 0.68 })
            } else {
                c(p.surface_container_high)
            };
            div()
                .id("footer-gateway-alert-pill")
                .mx(px(10.))
                .h(px(32.))
                .px(px(if effective_collapsed { 0. } else { 12. }))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(pill_bg)
                .hover(move |d| d.bg(hover_bg))
                .cursor_pointer()
                .flex()
                .items_center()
                .when(effective_collapsed, |d| d.justify_center())
                .gap(px(8.))
                .child(dot(p, gw_status))
                .when(!effective_collapsed, |d| {
                    d.child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(if gw_status == Status::Error {
                                p.error
                            } else {
                                p.text_secondary
                            }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(alert_text),
                    )
                })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.goto(PageId::Gateway);
                    cx.notify();
                }))
        });

        let mut footer = div()
            .flex_none()
            .pt(px(8.))
            .pb(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()).opacity(0.75))
            .flex()
            .flex_col()
            .gap(px(6.));

        for node in self.nav.footer_nodes() {
            footer = footer.child(match node {
                NavNode::Item(item) => self.nav_leaf_pill(item, effective_collapsed, false, cx),
                NavNode::Group(group) => self.nav_group_block(group, effective_collapsed, cx),
            });
        }
        if let Some(alert) = gw_alert_pill {
            footer = footer.child(alert);
        }

        let rail = div()
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .child(main_list)
            .child(footer);

        animate_rail_width(
            rail,
            SharedString::from(format!("sidebar-rail-{}", self.sidebar_anim_epoch)),
            prev_w,
            target_w,
            self.reduce_motion,
        )
    }
}
