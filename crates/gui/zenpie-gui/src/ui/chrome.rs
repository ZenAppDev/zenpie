use super::ShellView;
use super::components::{
    ContainerDynExt, c, c_alpha, dot, hairline_h, icon_action_btn, label, leading_slot, mono_text,
    pointer_on_hover, row_m, scroll_column, state_layer_hover, weight,
};
use super::motion::motion_for;
use crate::model::federation::zone_label;
use crate::model::pages::Status;
use crate::model::session::{Command, InstanceConnectionState};
use crate::model::shell::{
    CapabilityPlugin, NavGroup, NavGroupId, NavItem, NavNode, NavSection, PageId, SettingsSection,
};
use crate::model::tokens::{Palette, size, type_scale};
use cpui::{Align, Container, CursorIcon, Rect, Response, Side, Ui};
use cpui_icons::IconName;

fn fill_row_m<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().min_w(0.0).items_center().gap(gap)
}

fn render_bar_chart_icon(ui: &mut Ui<'_>, icon_size: f32, color: u32) {
    let fg = c(color);
    ui.canvas(icon_size, icon_size)
        .pointer_events_none()
        .paint(move |painter| {
            let (w, h) = painter.size();
            let side = w.min(h);
            let (ox, oy, u) = ((w - side) * 0.5, (h - side) * 0.5, side / 24.0);
            let (sw, r) = (2.0 * u, u);
            for &(gx, top_y) in &[(6.5_f32, 14.5_f32), (12.0, 10.0), (17.5, 5.0)] {
                let (x, y, bh) = (ox + gx * u - r, oy + top_y * u - r, (20.0 - top_y) * u + sw);
                painter.rounded(Rect::new(x, y, sw, bh), r, fg);
            }
            let base = Rect::new(ox + 3.5 * u - r, oy + 20.0 * u - r, 17.0 * u + sw, sw);
            painter.rounded(base, r, fg);
        });
}

fn render_nav_group_icon(ui: &mut Ui<'_>, group: NavGroupId, icon_size: f32, color: u32) {
    let icon = match group {
        NavGroupId::Agents => IconName::Wrench,
        NavGroupId::Insights => return render_bar_chart_icon(ui, icon_size, color),
        NavGroupId::Capabilities => IconName::Layers,
        NavGroupId::ModelsGateway => IconName::Cpu,
        NavGroupId::Settings => IconName::Settings,
    };
    ui.icon(icon).size(icon_size).text_color(c(color));
}

fn nav_icon(page: &PageId, capabilities: &[CapabilityPlugin]) -> IconName {
    match page {
        PageId::Overview => IconName::Home,
        PageId::Agents => IconName::Wrench,
        PageId::AgentDefaults => IconName::Settings,
        PageId::Mcp => IconName::Share,
        PageId::Skills => IconName::FileMarkdown,
        PageId::GlobalRules | PageId::Requests => IconName::FileText,
        PageId::Providers => IconName::Cpu,
        PageId::Routing => IconName::ArrowLeftRight,
        PageId::Gateway | PageId::Settings(SettingsSection::Network) => IconName::Globe,
        PageId::Usage => IconName::Diagram,
        PageId::Logs => IconName::Terminal,
        PageId::Plugins => IconName::Modules,
        PageId::Settings(SettingsSection::Appearance) => IconName::Palette,
        PageId::Settings(SettingsSection::General) => IconName::Gear,
        PageId::Settings(SettingsSection::Sync) => IconName::Sync,
        PageId::Settings(SettingsSection::RemoteServers) => IconName::Server,
        PageId::Settings(SettingsSection::About) => IconName::Info,
        PageId::Capability(id) => {
            let slot = capabilities
                .iter()
                .find(|c| &c.plugin_id == id)
                .map(|c| c.slot.as_str());
            match slot {
                Some("mcp") => IconName::Share,
                Some("skills") => IconName::FileMarkdown,
                _ => IconName::Terminal,
            }
        }
    }
}

enum SidebarNavAction {
    Goto(PageId),
    ToggleGroup(NavGroupId),
}

fn nav_cursor(ui: &mut Ui<'_>, resp: &Response, disabled: bool) {
    if disabled {
        if resp.hovered() {
            ui.set_cursor(CursorIcon::NotAllowed);
        }
    } else {
        pointer_on_hover(ui, resp);
    }
}

fn nav_colors(p: &Palette, disabled: bool, active: bool, group_accent: bool) -> (u32, u32) {
    if disabled {
        (p.text_tertiary, p.text_tertiary)
    } else if active {
        let fg = if group_accent {
            p.accent_text
        } else {
            p.on_primary_container
        };
        (fg, fg)
    } else {
        (p.text_primary, p.text_secondary)
    }
}

fn tip_right(ui: &mut Ui<'_>, resp: &Response, text: &str) {
    ui.tooltip_with(resp, text)
        .side(Side::Right)
        .align(Align::Center);
}

#[inline(never)]
fn nav_button_shell(
    ui: &mut Ui<'_>,
    p: &Palette,
    (collapsed, is_child, active, disabled): (bool, bool, bool, bool),
    tip_label: &str,
    content: &mut dyn FnMut(&mut Ui<'_>),
) -> bool {
    let hover_bg = state_layer_hover(p, false);
    fn style<'u, 'a>(
        base: Container<'u, 'a>,
        p: &Palette,
        active: bool,
        disabled: bool,
        hover_bg: cpui::Color,
    ) -> Container<'u, 'a> {
        base.rounded(size::CONTROL_RADIUS)
            .when(disabled, |r| r.opacity(0.58))
            .when(active, |r| r.bg(c(p.primary_container)))
            .when(!active && !disabled, |r| r.hover(|s| s.bg(hover_bg)))
    }
    let resp = if collapsed {
        ui.row()
            .w_fill()
            .justify_center()
            .show_with_response_ret(|ui| {
                style(
                    ui.row().w(44.0).h(34.0).center(),
                    p,
                    active,
                    disabled,
                    hover_bg,
                )
                .show_with_response(|ui| content(ui))
            })
            .0
            .1
    } else {
        let base = if is_child {
            ui.row().w_fill().h(30.0).pl(22.0).pr(10.0)
        } else {
            ui.row().w_fill().mx(10.0).h(34.0).px(10.0).gap(8.0)
        };
        style(
            base.items_center().justify_between(),
            p,
            active,
            disabled,
            hover_bg,
        )
        .show_with_response(|ui| content(ui))
        .1
    };
    if collapsed {
        let tip = if disabled {
            format!("{tip_label} · 仅限本地实例")
        } else {
            tip_label.to_string()
        };
        tip_right(ui, &resp, &tip);
    } else if disabled {
        tip_right(ui, &resp, "仅限本地实例");
    }
    nav_cursor(ui, &resp, disabled);
    !disabled && resp.clicked()
}

#[inline(never)]
fn render_window_controls(ui: &mut Ui<'_>, p: &Palette) {
    if cfg!(target_os = "macos") {
        return;
    }
    row_m(ui, 2.0).pl(4.0).show(|ui| {
        if ui
            .button("最小化")
            .icon(IconName::Minus)
            .ghost()
            .icon_only()
            .tooltip("最小化")
            .clicked()
        {
            ui.minimize_window();
        }
        let is_max = ui.window_maximized();
        let (lbl, tip, icon) = if is_max {
            ("还原", "还原窗口", IconName::WindowRestore)
        } else {
            ("最大化", "最大化窗口", IconName::WindowMaximize)
        };
        let btn = ui.button(lbl).icon(icon).ghost().icon_only().tooltip(tip);
        if btn.maximize_button().clicked() {
            ui.set_window_maximized(!is_max);
        }
        let close_fg = p.text_secondary;
        if icon_action_btn(
            ui,
            IconName::Close,
            (30.0, 14.0),
            close_fg,
            None,
            c(p.error),
            "关闭窗口",
        ) {
            ui.request_close();
        }
    });
}

impl ShellView {
    pub(in crate::ui) fn remote_workspace_banner(&mut self, ui: &mut Ui<'_>) {
        let Some(remote_name) = self.active_remote_label() else {
            return;
        };
        let p = *self.palette();
        let zone_suffix = self
            .live
            .as_ref()
            .and_then(|l| l.active_remote_server())
            .map(|s| match s.latency_ms {
                Some(ms) => format!("（{} · {ms} ms）", zone_label(s.zone)),
                None => format!("（{}）", zone_label(s.zone)),
            })
            .unwrap_or_default();
        let msg =
            format!("当前正在操作远程服务器：{remote_name}{zone_suffix}，修改将直接在该服务器生效");
        ui.column().w_fill().show(|ui| {
            ui.row()
                .w_fill()
                .min_h(size::REMOTE_BANNER_H)
                .px(14.0)
                .py(3.0)
                .bg(c(p.info_soft))
                .items_center()
                .gap(7.0)
                .show(|ui| {
                    ui.icon(IconName::Globe).size(13.0).text_color(c(p.info));
                    ui.text(msg)
                        .w_fill()
                        .text_size(12.0)
                        .font_medium()
                        .text_color(c(p.info))
                        .truncate();
                });
            ui.row().w_fill().h(1.0).bg(c_alpha(p.info, 0.24));
        });
    }

    pub(in crate::ui) fn top_bar(&mut self, ui: &mut Ui<'_>, effective_collapsed: bool) {
        let p = *self.palette();
        let insets = ui.title_bar_insets();
        let left_pad = if insets.left > 0.0 {
            if cfg!(target_os = "macos") {
                insets.left
            } else {
                insets.left + 8.0
            }
        } else if cfg!(target_os = "macos") {
            size::MACOS_TRAFFIC_LIGHTS + 8.0
        } else {
            12.0
        };
        let bar_h = if cfg!(target_os = "macos") {
            size::TOPBAR_H
        } else {
            size::TOPBAR_H.max(insets.height)
        };
        let shortcut = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let hover_bg = state_layer_hover(&p, false);
        let active_conn = self
            .live
            .as_ref()
            .map_or(InstanceConnectionState::Running, |l| l.active_connection());
        let remote_label = self.active_remote_label();
        let is_remote = remote_label.is_some();
        let ota_restarting =
            self.ota_restarting || crate::model::updater::is_ota_apply_in_progress();
        let live_gui_ota = self.live.as_ref().and_then(|l| l.gui_ota.as_ref());
        let live_gw_ota = self.live.as_ref().and_then(|l| l.gateway_ota.as_ref());
        let update_pill = super::update_dialog::topbar_update_pill(
            live_gui_ota,
            live_gw_ota,
            self.ota_hint.as_deref(),
            ota_restarting,
            self.live.as_ref().map_or(0, |l| l.plugin_update_count()),
        );
        let brand_bmp = if p.is_dark() {
            self.brand_dark.as_ref()
        } else {
            self.brand_light.as_ref()
        };
        let (mut toggle_sidebar, mut open_palette, mut click_ota, mut toggle_privacy) =
            (false, false, false, false);
        let mut ws_trigger = None;

        ui.column().w_fill().bg(c(p.canvas)).show(|ui| {
            let right_pad = if cfg!(target_os = "macos") { 10.0 } else { 6.0 };
            ui.row()
                .w_fill()
                .h(bar_h)
                .pl(left_pad)
                .pr(right_pad)
                .items_center()
                .justify_between()
                .gap(12.0)
                .drag_window()
                .show(|ui| {
                    fill_row_m(ui, 8.0).show(|ui| {
                        let rail_icon = if effective_collapsed {
                            IconName::SidebarCollapsed
                        } else {
                            IconName::Sidebar
                        };
                        let tip = if cfg!(target_os = "macos") {
                            "折叠/展开侧边栏 (⌘B)"
                        } else {
                            "折叠/展开侧边栏 (Ctrl+B)"
                        };
                        toggle_sidebar = icon_action_btn(
                            ui,
                            rail_icon,
                            (30.0, 16.0),
                            p.text_secondary,
                            None,
                            hover_bg,
                            tip,
                        );
                        row_m(ui, 8.0).show(|ui| {
                            if let Some(bmp) = brand_bmp {
                                ui.image(bmp).size(20.0, 20.0);
                            }
                            ui.text("ZenPie")
                                .text_size(15.0)
                                .font_semibold()
                                .line_height(20.0)
                                .text_color(c(p.text_primary))
                                .truncate();
                        });
                        let (pill_bg, pill_fg, pill_border) = if is_remote {
                            (p.info_soft, p.info, c_alpha(p.info, 0.32))
                        } else {
                            (p.surface_container_low, p.text_primary, c(p.hairline))
                        };
                        let pill_label = remote_label
                            .as_ref()
                            .map_or_else(|| "本机".into(), |n| format!("{n} · 远程"));
                        let (_, resp) = ui
                            .row()
                            .h(30.0)
                            .min_w(0.0)
                            .px(10.0)
                            .gap(6.0)
                            .items_center()
                            .rounded(size::CONTROL_RADIUS)
                            .bg(c(pill_bg))
                            .border(1.0, pill_border)
                            .hover(|s| s.bg(hover_bg))
                            .show_with_response(|ui| {
                                let show_dot = !is_remote
                                    || matches!(
                                        active_conn,
                                        InstanceConnectionState::Disconnected
                                            | InstanceConnectionState::SafeMode
                                    );
                                if show_dot {
                                    dot(ui, &p, active_conn.status());
                                } else {
                                    ui.icon(IconName::Globe).size(13.0).text_color(c(p.info));
                                }
                                label(ui, type_scale::SUB, pill_fg, &pill_label)
                                    .font_semibold()
                                    .truncate();
                                let chev = if is_remote { p.info } else { p.text_secondary };
                                ui.icon(IconName::ChevronDown)
                                    .size(12.0)
                                    .text_color(c(chev));
                            });
                        ui.tooltip(&resp, format!("{pill_label} · {}", active_conn.label()));
                        pointer_on_hover(ui, &resp);
                        ws_trigger = Some(resp);
                    });

                    let (_, cmd_resp) = ui
                        .row()
                        .w(360.0)
                        .min_w(180.0)
                        .max_w(size::COMMAND_BAR_W.1)
                        .h(32.0)
                        .px(12.0)
                        .gap(8.0)
                        .items_center()
                        .justify_between()
                        .rounded(size::CONTROL_RADIUS)
                        .bg(c(p.surface_container_low))
                        .border(1.0, c(p.hairline))
                        .hover(|s| s.bg(c(p.surface_container)))
                        .show_with_response(|ui| {
                            fill_row_m(ui, 8.0).show(|ui| {
                                ui.icon(IconName::Search)
                                    .size(13.0)
                                    .text_color(c(p.text_tertiary));
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_tertiary,
                                    "搜索页面、工具或配对串…",
                                )
                                .w_fill()
                                .truncate();
                            });
                            mono_text(ui, p.text_tertiary, shortcut).truncate();
                        });
                    pointer_on_hover(ui, &cmd_resp);
                    open_palette = cmd_resp.clicked();

                    fill_row_m(ui, 6.0).justify_end().show(|ui| {
                        if let Some(pill) = &update_pill {
                            let pill_hover = state_layer_hover(&p, pill.primary);
                            let (bg, fg) = if pill.locked_remote {
                                (p.surface_container_high, p.text_tertiary)
                            } else if pill.primary {
                                (p.primary_container, p.on_primary_container)
                            } else if pill.status == Status::Warn {
                                (p.warn_soft, p.warn)
                            } else {
                                (p.surface_container_high, p.text_secondary)
                            };
                            let (_, ota_resp) = ui
                                .row()
                                .min_h(28.0)
                                .min_w(0.0)
                                .px(10.0)
                                .py(3.0)
                                .gap(6.0)
                                .rounded(size::CONTROL_RADIUS)
                                .bg(c(bg))
                                .when(pill.locked_remote, |r| r.opacity(0.58))
                                .when(!pill.locked_remote, |r| r.hover(|s| s.bg(pill_hover)))
                                .items_center()
                                .show_with_response(|ui| {
                                    if !pill.locked_remote {
                                        dot(ui, &p, pill.status);
                                    }
                                    ui.text(&pill.label)
                                        .text_size(12.0)
                                        .font_medium()
                                        .tabular_nums(true)
                                        .text_color(c(fg))
                                        .truncate();
                                    if pill.locked_remote {
                                        ui.icon(IconName::Lock)
                                            .size(11.5)
                                            .text_color(c(p.text_secondary));
                                    }
                                });
                            ui.tooltip(&ota_resp, &pill.tooltip);
                            nav_cursor(ui, &ota_resp, pill.locked_remote);
                            click_ota = !pill.locked_remote && ota_resp.clicked();
                        }

                        let (ic, fg, bg, tip) = if self.hide_accounts {
                            (
                                IconName::EyeOff,
                                p.on_primary_container,
                                Some(c(p.primary_container)),
                                "隐私模式已开启：点击显示账号与备注",
                            )
                        } else {
                            (
                                IconName::Eye,
                                p.text_secondary,
                                None,
                                "隐藏账号与敏感信息（隐私模式）",
                            )
                        };
                        toggle_privacy =
                            icon_action_btn(ui, ic, (30.0, 15.0), fg, bg, hover_bg, tip);
                        render_window_controls(ui, &p);
                    });
                });
            hairline_h(ui, &p);
        });

        if toggle_sidebar {
            self.toggle_sidebar_collapsed();
        }
        if open_palette {
            self.palette_open = !self.palette_open;
            self.palette_query.clear();
            self.palette_selected = 0;
        }
        if click_ota {
            self.update_dialog_open = true;
        }
        if toggle_privacy {
            self.toggle_hide_accounts();
        }
        if let Some(resp) = ws_trigger {
            if resp.clicked()
                && let Some(live) = &self.live
            {
                let _ = live.tx.send(Command::RefreshWorkspaceServers);
            }
            self.workspace_popover_for(ui, &resp);
        }
    }

    fn nav_plugin_id<'a>(&'a self, page: &'a PageId) -> Option<&'a str> {
        let slot = |s: &str| {
            self.capabilities
                .iter()
                .find(|c| c.slot == s)
                .map(|c| c.plugin_id.as_str())
        };
        match page {
            PageId::Mcp => slot("mcp"),
            PageId::Skills => slot("skills"),
            PageId::Capability(id) => Some(id.as_str()),
            _ => None,
        }
    }

    fn render_nav_item(
        &self,
        ui: &mut Ui<'_>,
        item: &NavItem,
        collapsed: bool,
        is_child: bool,
        disabled: bool,
    ) -> Option<SidebarNavAction> {
        let p = *self.palette();
        let active = !disabled && item.page == self.page;
        let icon = nav_icon(&item.page, &self.capabilities);
        let nav_svg = (!is_child || collapsed)
            .then(|| {
                self.nav_plugin_id(&item.page)
                    .and_then(|pid| self.live.as_ref()?.plugin_icon_svg(pid))
                    .and_then(crate::ui::svg_icon::parse_svg_icon)
            })
            .flatten();
        let update_count = (item.page == PageId::Plugins)
            .then(|| {
                self.live
                    .as_ref()
                    .map(|l| l.plugin_update_count())
                    .filter(|&n| n > 0)
            })
            .flatten();
        let (fg, icon_fg) = nav_colors(&p, disabled, active, false);
        let lbl = &item.label;
        let draw_icon = |ui: &mut Ui<'_>| {
            let svg = nav_svg.clone();
            crate::ui::svg_icon::render_parsed_plugin_icon(ui, svg, icon, 16.0, icon_fg);
        };
        let clicked = nav_button_shell(
            ui,
            &p,
            (collapsed, is_child, active, disabled),
            lbl,
            &mut |ui| {
                if collapsed {
                    draw_icon(ui);
                    return;
                }
                let fw = weight(if active { 600 } else { 500 });
                if is_child {
                    label(ui, type_scale::SUB, fg, lbl)
                        .font_weight(fw)
                        .truncate();
                } else {
                    row_m(ui, 10.0).min_w(0.0).show(|ui| {
                        draw_icon(ui);
                        label(ui, type_scale::BODY, fg, lbl)
                            .font_weight(fw)
                            .truncate();
                    });
                }
                if disabled {
                    let lock_fg = if is_child {
                        p.text_tertiary
                    } else {
                        p.text_secondary
                    };
                    ui.icon(IconName::Lock).size(12.0).text_color(c(lock_fg));
                } else if let Some(count) = update_count {
                    let cnt_fg = if active {
                        p.on_primary_container
                    } else {
                        p.accent_text
                    };
                    ui.text(count)
                        .text_size(12.0)
                        .font_semibold()
                        .text_color(c(cnt_fg));
                }
            },
        );
        clicked.then(|| SidebarNavAction::Goto(item.page.clone()))
    }

    fn render_nav_group_menu(
        &self,
        ui: &mut Ui<'_>,
        group: &NavGroup,
        collapsed: bool,
        ctx: crate::model::shell::WorkspaceContext,
    ) -> Option<SidebarNavAction> {
        let p = *self.palette();
        let disabled = !group.is_available(ctx);
        let has_active = !disabled && group.contains_page(&self.page);
        let group_id = group.id;
        let expanded = !disabled && self.expanded_groups.contains(&group_id);
        let lbl = &group.label;

        if collapsed {
            let icon_fg = nav_colors(&p, disabled, has_active, false).1;
            let hit = nav_button_shell(
                ui,
                &p,
                (true, false, has_active, disabled),
                lbl,
                &mut |ui| {
                    render_nav_group_icon(ui, group_id, 16.0, icon_fg);
                },
            );
            return hit.then(|| SidebarNavAction::Goto(group.default_page_for(ctx)));
        }

        let (parent_fg, parent_icon_fg) = nav_colors(&p, disabled, has_active, true);
        let (mut clicked_header, mut child_action) = (false, None);
        ui.column().w_fill().gap(2.0).show(|ui| {
            let fill = has_active && !expanded;
            clicked_header =
                nav_button_shell(ui, &p, (false, false, fill, disabled), lbl, &mut |ui| {
                    row_m(ui, 10.0).min_w(0.0).show(|ui| {
                        render_nav_group_icon(ui, group_id, 16.0, parent_icon_fg);
                        let fw = weight(if has_active { 600 } else { 500 });
                        label(ui, type_scale::BODY, parent_fg, lbl)
                            .font_weight(fw)
                            .truncate();
                    });
                    let (ic, sz) = if disabled {
                        (IconName::Lock, 12.0)
                    } else if expanded {
                        (IconName::ChevronDown, 13.0)
                    } else {
                        (IconName::ChevronRight, 13.0)
                    };
                    ui.icon(ic).size(sz).text_color(c(p.text_tertiary));
                });
            let motion = motion_for(self.reduce_motion, 0.14);
            let turn = ui.animate_with(
                ("nav-group-turn", group_id),
                if expanded { 1.0_f32 } else { 0.0_f32 },
                motion,
            );
            if expanded || turn > 0.01 {
                let col = ui
                    .column()
                    .w_fill()
                    .pl(24.0)
                    .pr(10.0)
                    .pt(1.0)
                    .pb(4.0)
                    .gap(2.0);
                col.opacity(turn).show(|ui| {
                    for child in &group.children {
                        let dis = disabled || !child.page.is_available(ctx);
                        let act = self.render_nav_item(ui, child, false, true, dis);
                        if act.is_some() {
                            child_action = act;
                        }
                    }
                });
            }
        });

        child_action.or_else(|| {
            clicked_header.then(|| {
                if group_id == NavGroupId::Settings && !expanded {
                    SidebarNavAction::Goto(group.default_page_for(ctx))
                } else {
                    SidebarNavAction::ToggleGroup(group_id)
                }
            })
        })
    }

    fn render_nav_node(
        &self,
        ui: &mut Ui<'_>,
        node: &NavNode,
        collapsed: bool,
        ctx: crate::model::shell::WorkspaceContext,
    ) -> Option<SidebarNavAction> {
        match node {
            NavNode::Item(item) => {
                let dis = !item.page.is_available(ctx);
                self.render_nav_item(ui, item, collapsed, false, dis)
            }
            NavNode::Group(group) => self.render_nav_group_menu(ui, group, collapsed, ctx),
        }
    }

    pub(in crate::ui) fn sidebar(&mut self, ui: &mut Ui<'_>, effective_collapsed: bool) {
        let p = *self.palette();
        let target_t = if effective_collapsed { 1.0 } else { 0.0 };
        let t = ui.animate_with(
            "sidebar-width",
            target_t,
            motion_for(self.reduce_motion, 0.18),
        );
        let rail_w = size::SIDEBAR_W + (size::SIDEBAR_COLLAPSED_W - size::SIDEBAR_W) * t;
        let active_conn = self
            .live
            .as_ref()
            .map_or(InstanceConnectionState::Running, |l| l.active_connection());
        let is_remote = self.is_remote_workspace();
        let ctx = self.workspace_context();
        let (mut nav_action, mut goto_gateway) = (None, false);

        ui.column()
            .w(rail_w)
            .h_fill()
            .justify_between()
            .overflow_hidden()
            .bg(c(p.sidebar))
            .show(|ui| {
                scroll_column(ui).py(10.0).gap(2.0).show(|ui| {
                    if !effective_collapsed {
                        ui.row().w_fill().px(20.0).pt(2.0).pb(4.0).show(|ui| {
                            label(ui, type_scale::CAPTION, p.text_tertiary, "工作台")
                                .font_weight(weight(500));
                        });
                    }
                    for node in self.nav.main_nodes() {
                        if node.section() == NavSection::Extend {
                            ui.column()
                                .w_fill()
                                .px(12.0)
                                .pt(10.0)
                                .pb(6.0)
                                .show(|ui| hairline_h(ui, &p));
                        }
                        let act = self.render_nav_node(ui, node, effective_collapsed, ctx);
                        if act.is_some() {
                            nav_action = act;
                        }
                    }
                });

                ui.column().w_fill().pb(10.0).pt(8.0).gap(4.0).show(|ui| {
                    hairline_h(ui, &p);
                    for node in self.nav.footer_nodes() {
                        let act = self.render_nav_node(ui, node, effective_collapsed, ctx);
                        if act.is_some() {
                            nav_action = act;
                        }
                    }
                    if active_conn != InstanceConnectionState::Running {
                        let gw_status = active_conn.status();
                        let alert_text = match active_conn {
                            InstanceConnectionState::SafeMode => "运行受限",
                            InstanceConnectionState::Disconnected if is_remote => {
                                "当前服务器未连接"
                            }
                            InstanceConnectionState::Disconnected => "本地服务未连接",
                            InstanceConnectionState::Stopped => "本地服务已停止",
                            InstanceConnectionState::NotInstalled => "本地服务未安装",
                            InstanceConnectionState::Connecting => "正在连接…",
                            InstanceConnectionState::Running => "",
                        };
                        let px = if effective_collapsed { 0.0 } else { 10.0 };
                        let gap = if effective_collapsed { 0.0 } else { 10.0 };
                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .mx(10.0)
                            .h(32.0)
                            .px(px)
                            .gap(gap)
                            .rounded(size::CONTROL_RADIUS)
                            .bg(c(p.surface_container))
                            .hover(|s| s.bg(state_layer_hover(&p, false)))
                            .items_center()
                            .when(effective_collapsed, |r| r.justify_center())
                            .show_with_response(|ui| {
                                leading_slot(ui, 16.0, |ui| dot(ui, &p, gw_status));
                                if !effective_collapsed {
                                    let fg = if gw_status == Status::Error {
                                        p.error
                                    } else {
                                        p.text_secondary
                                    };
                                    ui.text(alert_text)
                                        .text_size(12.0)
                                        .font_medium()
                                        .text_color(c(fg))
                                        .truncate();
                                }
                            });
                        pointer_on_hover(ui, &resp);
                        goto_gateway = resp.clicked();
                    }
                });
            });

        match nav_action {
            Some(SidebarNavAction::Goto(page)) => {
                self.goto(page);
                self.drawer = false;
            }
            Some(SidebarNavAction::ToggleGroup(group_id)) => self.toggle_nav_group(group_id),
            None => {}
        }
        if goto_gateway {
            if active_conn.is_not_installed() {
                self.goto(PageId::Overview);
            } else {
                self.goto(PageId::Gateway);
            }
        }
    }
}
