//! 顶栏（集成标题栏、常驻「本机 ▾ / 🌐 远程服务器 ▾」工作区切换胶囊、外观与搜索触发器）、
//! 远程工作区细横幅与两级可折叠侧栏导航（CPUI 即时模式）。

use cpui::{Align, CursorIcon, Rect, Side, Ui};
use cpui_icons::IconName;

use super::components::{
    c, c_alpha, dot, hairline_h, label, mono_text, pointer_on_hover, scroll_column,
    state_layer_hover, weight,
};
use super::motion::motion_for;
use super::{ShellView, state};
use crate::federation::zone_label;
use crate::pages::Status;
use crate::session::{Command, InstanceConnectionState, WorkspaceTarget};
use crate::shell::{
    CapabilityPlugin, NavGroup, NavGroupId, NavItem, NavNode, NavSection, PageId, SettingsSection,
};
use crate::tokens::{size, type_scale};

/// Crisp 24×24-grid stroked bar-chart icon matching `cpui-icons` stroke weight & round caps.
fn render_bar_chart_icon(ui: &mut Ui<'_>, icon_size: f32, color: u32) {
    let fg = c(color);
    ui.canvas(icon_size, icon_size)
        .pointer_events_none()
        .paint(move |painter| {
            let (w, h) = painter.size();
            let side = w.min(h);
            let ox = (w - side) * 0.5;
            let oy = (h - side) * 0.5;
            let u = side / 24.0;
            let sw = 2.0 * u;
            let half = sw * 0.5;
            let r = half;

            // Three rounded vertical bars increasing from left to right (short, medium, tall)
            for &(gx, top_y) in &[(6.5_f32, 14.5_f32), (12.0, 10.0), (17.5, 5.0)] {
                let x = ox + gx * u - half;
                let y = oy + top_y * u - half;
                let bar_h = (20.0 - top_y) * u + sw;
                painter.rounded(Rect::new(x, y, sw, bar_h), r, fg);
            }
            // Horizontal baseline
            painter.rounded(
                Rect::new(ox + 3.5 * u - half, oy + 20.0 * u - half, 17.0 * u + sw, sw),
                r,
                fg,
            );
        });
}

fn render_nav_group_icon(ui: &mut Ui<'_>, group: NavGroupId, icon_size: f32, color: u32) {
    match group {
        NavGroupId::Agents => {
            ui.icon(IconName::Wrench)
                .size(icon_size)
                .text_color(c(color));
        }
        NavGroupId::Insights => render_bar_chart_icon(ui, icon_size, color),
        NavGroupId::Capabilities => {
            ui.icon(IconName::Layers)
                .size(icon_size)
                .text_color(c(color));
        }
        NavGroupId::ModelsGateway => {
            ui.icon(IconName::Cpu).size(icon_size).text_color(c(color));
        }
        NavGroupId::Settings => {
            ui.icon(IconName::Settings)
                .size(icon_size)
                .text_color(c(color));
        }
    }
}

fn nav_icon(page: &PageId, capabilities: &[CapabilityPlugin]) -> IconName {
    match page {
        PageId::Overview => IconName::Home,
        PageId::Agents => IconName::Wrench,
        PageId::AgentDefaults => IconName::Settings,
        PageId::Mcp => IconName::Share,
        PageId::Skills => IconName::FileMarkdown,
        PageId::GlobalRules => IconName::FileText,
        PageId::Providers => IconName::Cpu,
        PageId::Routing => IconName::ArrowLeftRight,
        PageId::Gateway => IconName::Globe,
        PageId::Usage => IconName::Diagram,
        PageId::Requests => IconName::FileText,
        PageId::Logs => IconName::Terminal,
        PageId::Plugins => IconName::Modules,
        PageId::Settings(SettingsSection::Appearance) => IconName::Palette,
        PageId::Settings(SettingsSection::Network) => IconName::Globe,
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

impl ShellView {
    /// 聚焦在远程服务器时显示在工作区顶部的 28px 轻量横幅（带一键「切回本机」按钮）。
    pub(in crate::ui) fn remote_workspace_banner(&mut self, ui: &mut Ui<'_>) {
        let Some(remote_name) = self.active_remote_label() else {
            return;
        };
        let p = *self.palette();
        let hover_bg = state_layer_hover(&p, false);
        let zone_suffix = self
            .live
            .as_ref()
            .and_then(|l| l.active_remote_server())
            .map(|s| match s.latency_ms {
                Some(ms) => format!("（{} · {} ms）", zone_label(s.zone), ms),
                None => format!("（{}）", zone_label(s.zone)),
            })
            .unwrap_or_default();

        let mut switch_local = false;
        ui.column().w_fill().children(|ui| {
            ui.row()
                .w_fill()
                .min_h(size::REMOTE_BANNER_H)
                .px(14.0)
                .py(3.0)
                .bg(c(p.info_soft))
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_center()
                        .gap(7.0)
                        .children(|ui| {
                            ui.icon(IconName::Globe).size(13.0).text_color(c(p.info));
                            ui.text(format_args!(
                                "当前正在操作远程服务器：{remote_name}{zone_suffix}，修改将直接在该服务器生效"
                            ))
                            .w_fill()
                            .text_size(12.0)
                            .font_medium()
                            .text_color(c(p.info))
                            .truncate();
                        });

                    let (_, resp) = ui
                        .row()
                        .min_h(21.0)
                        .px(9.0)
                        .py(2.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .bg(c(p.canvas))
                        .border(1.0, c_alpha(p.info, 0.32))
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .gap(4.0)
                        .children_with_response(|ui| {
                            ui.text("切回本机")
                                .text_size(11.5)
                                .font_semibold()
                                .text_color(c(p.info))
                                .truncate();
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        switch_local = true;
                    }
                });
            ui.row().w_fill().h(1.0).bg(c_alpha(p.info, 0.24));
        });

        if switch_local && let Some(live) = &self.live {
            let _ = live
                .tx
                .send(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
        }
    }

    /// 集成标题栏与顶栏：侧栏折叠、品牌图标、常驻工作区切换胶囊、居中搜索触发器、OTA 提示、隐私模式、快捷外观与窗口控制按钮。
    pub(in crate::ui) fn top_bar(&mut self, ui: &mut Ui<'_>, effective_collapsed: bool) {
        let p = *self.palette();
        let insets = ui.title_bar_insets();
        let left_pad = if insets.left > 0.0 {
            insets.left + 8.0
        } else if cfg!(target_os = "macos") {
            size::MACOS_TRAFFIC_LIGHTS + 8.0
        } else {
            12.0
        };
        let bar_h = size::TOPBAR_H.max(insets.height);
        let shortcut = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let hover_bg = state_layer_hover(&p, false);
        let active_conn = self
            .live
            .as_ref()
            .map_or(InstanceConnectionState::Running, |live| {
                live.active_connection()
            });
        let remote_label = self.active_remote_label();
        let is_remote = remote_label.is_some();
        let ota_hint = self.ota_hint.clone();
        let ota_is_ready = self
            .live
            .as_ref()
            .and_then(|l| l.ota.as_ref())
            .is_some_and(|o| matches!(o.state, zenpie_x::ota::UpdateState::Ready(_)));
        let ota_restarting = self.ota_restarting || crate::updater::is_ota_apply_in_progress();
        #[cfg(test)]
        {
            self.ota_pill_rect = None;
        }
        let brand_bmp = if p.is_dark() {
            self.brand_dark.clone()
        } else {
            self.brand_light.clone()
        };

        let mut toggle_sidebar = false;
        let mut open_palette = false;
        let mut click_ota = false;
        let mut toggle_privacy = false;
        let mut ws_trigger = None;

        ui.row()
            .w_fill()
            .h(bar_h)
            .pl(left_pad)
            .pr(if cfg!(target_os = "macos") { 10.0 } else { 6.0 })
            .items_center()
            .justify_between()
            .gap(12.0)
            .drag_window()
            .children(|ui| {
                // Left zone: sidebar toggle + ZenPie brand + workspace switcher pill
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        let (_, rail_resp) = ui
                            .row()
                            .size(30.0, 30.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .hover(|s| s.bg(hover_bg))
                            .center()
                            .children_with_response(|ui| {
                                ui.icon(if effective_collapsed {
                                    IconName::SidebarCollapsed
                                } else {
                                    IconName::Sidebar
                                })
                                .size(16.0)
                                .text_color(c(p.text_secondary));
                            });
                        ui.tooltip(&rail_resp, "折叠/展开侧边栏 (Ctrl+B)");
                        pointer_on_hover(ui, &rail_resp);
                        if rail_resp.clicked() {
                            toggle_sidebar = true;
                        }

                        // Brand logo + title
                        ui.row().items_center().gap(8.0).children(|ui| {
                            if let Some(bmp) = &brand_bmp {
                                ui.image(bmp).size(22.0, 22.0);
                            }
                            ui.text("ZenPie")
                                .text_size(15.5)
                                .font_semibold()
                                .line_height(20.0)
                                .text_color(c(p.text_primary))
                                .truncate();
                        });

                        // Workspace switcher pill
                        let pill_bg = if is_remote {
                            c(p.info_soft)
                        } else if p.is_translucent() {
                            c_alpha(p.surface_container_high, 0.76)
                        } else {
                            c(p.surface_container_high)
                        };
                        let pill_fg = if is_remote { p.info } else { p.text_primary };
                        let pill_label = match &remote_label {
                            Some(name) => format!("{name} · 远程"),
                            None => "本机".into(),
                        };

                        let (_, resp) = ui
                            .row()
                            .min_h(28.0)
                            .min_w(0.0)
                            .px(10.0)
                            .py(3.0)
                            .gap(6.0)
                            .items_center()
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(pill_bg)
                            .when(is_remote, |r| r.border(1.0, c_alpha(p.info, 0.32)))
                            .hover(|s| s.bg(hover_bg))
                            .children_with_response(|ui| {
                                if is_remote {
                                    if matches!(
                                        active_conn,
                                        InstanceConnectionState::Disconnected
                                            | InstanceConnectionState::SafeMode
                                    ) {
                                        dot(ui, &p, active_conn.status());
                                    } else {
                                        ui.icon(IconName::Globe).size(13.0).text_color(c(p.info));
                                    }
                                } else {
                                    dot(ui, &p, active_conn.status());
                                }
                                label(ui, type_scale::SUB, pill_fg, &pill_label)
                                    .font_semibold()
                                    .truncate();
                                ui.icon(IconName::ChevronDown).size(12.0).text_color(c(
                                    if is_remote { p.info } else { p.text_secondary },
                                ));
                            });
                        let ws_tip = format!("{} · {}", pill_label, active_conn.label());
                        ui.tooltip(&resp, &ws_tip);
                        pointer_on_hover(ui, &resp);
                        ws_trigger = Some(resp);
                    });

                // Center command palette trigger
                let search_bg = if p.is_translucent() {
                    c_alpha(p.canvas, if p.is_dark() { 0.56 } else { 0.72 })
                } else {
                    c(p.surface_container_high)
                };
                let (_, cmd_resp) = ui
                    .row()
                    .w(340.0)
                    .min_w(180.0)
                    .max_w(size::COMMAND_BAR_W.1)
                    .h(30.0)
                    .px(12.0)
                    .gap(8.0)
                    .items_center()
                    .justify_between()
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(search_bg)
                    .hover(|s| s.bg(hover_bg))
                    .children_with_response(|ui| {
                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                            ui.icon(IconName::Search)
                                .size(13.5)
                                .text_color(c(p.text_secondary));
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                if is_remote {
                                    "搜索页面、插件或主题…"
                                } else {
                                    "搜索页面、工具、主题或粘贴配对码…"
                                },
                            )
                            .w_fill()
                            .truncate();
                        });
                        mono_text(ui, p.text_tertiary, shortcut).truncate();
                    });
                pointer_on_hover(ui, &cmd_resp);
                if cmd_resp.clicked() {
                    open_palette = true;
                }

                // Right zone: OTA hint + Privacy toggle + Window controls
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .justify_end()
                    .gap(6.0)
                    .children(|ui| {
                        if let Some(hint) = &ota_hint {
                            let pill_hover = state_layer_hover(&p, true);
                            let pill_text = if ota_is_ready && ota_restarting {
                                "正在重启更新…"
                            } else {
                                hint.as_str()
                            };
                            let (_, ota_resp) = ui
                                .row()
                                .min_h(28.0)
                                .min_w(0.0)
                                .px(10.0)
                                .py(3.0)
                                .gap(5.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(if is_remote {
                                    p.surface_container_high
                                } else {
                                    p.primary_container
                                }))
                                .when(is_remote, |r| r.opacity(0.58))
                                .when(!is_remote && !(ota_is_ready && ota_restarting), |r| {
                                    r.hover(|s| s.bg(pill_hover))
                                })
                                .items_center()
                                .children_with_response(|ui| {
                                    ui.text(pill_text)
                                        .text_size(12.0)
                                        .font_medium()
                                        .text_color(c(if is_remote {
                                            p.text_tertiary
                                        } else {
                                            p.on_primary_container
                                        }))
                                        .truncate();
                                    if is_remote {
                                        ui.icon(IconName::Lock)
                                            .size(11.5)
                                            .text_color(c(p.text_secondary));
                                    }
                                });
                            #[cfg(test)]
                            {
                                self.ota_pill_rect = Some(ota_resp.rect());
                            }
                            if is_remote {
                                ui.tooltip(&ota_resp, "仅限本地实例");
                                if ota_resp.hovered() {
                                    ui.set_cursor(CursorIcon::NotAllowed);
                                }
                            } else if !(ota_is_ready && ota_restarting) {
                                pointer_on_hover(ui, &ota_resp);
                                if ota_resp.clicked() {
                                    click_ota = true;
                                }
                            }
                        }

                        // Privacy mode eye toggle
                        let privacy_fg = if self.hide_accounts {
                            p.on_primary_container
                        } else {
                            p.text_secondary
                        };
                        let (_, priv_resp) = ui
                            .row()
                            .size(30.0, 30.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .when(self.hide_accounts, |r| r.bg(c(p.primary_container)))
                            .hover(|s| s.bg(hover_bg))
                            .center()
                            .children_with_response(|ui| {
                                ui.icon(if self.hide_accounts {
                                    IconName::EyeOff
                                } else {
                                    IconName::Eye
                                })
                                .size(15.0)
                                .text_color(c(privacy_fg));
                            });
                        ui.tooltip(
                            &priv_resp,
                            if self.hide_accounts {
                                "隐私模式已开启：点击显示账号与备注"
                            } else {
                                "隐藏账号与敏感信息（隐私模式）"
                            },
                        );
                        pointer_on_hover(ui, &priv_resp);
                        if priv_resp.clicked() {
                            toggle_privacy = true;
                        }

                        // Custom window controls on non-macOS (Windows / Linux with decorations=false)
                        if !cfg!(target_os = "macos") {
                            ui.row().pl(4.0).items_center().gap(2.0).children(|ui| {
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
                                if ui
                                    .button(if is_max { "还原" } else { "最大化" })
                                    .icon(if is_max {
                                        IconName::WindowRestore
                                    } else {
                                        IconName::WindowMaximize
                                    })
                                    .ghost()
                                    .icon_only()
                                    .tooltip(if is_max {
                                        "还原窗口"
                                    } else {
                                        "最大化窗口"
                                    })
                                    .maximize_button()
                                    .clicked()
                                {
                                    ui.set_window_maximized(!is_max);
                                }
                                let close_hover = c(p.error);
                                let (_, close_resp) = ui
                                    .row()
                                    .size(32.0, 32.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .hover(|s| s.bg(close_hover))
                                    .center()
                                    .children_with_response(|ui| {
                                        ui.icon(IconName::Close)
                                            .size(14.0)
                                            .text_color(c(p.text_secondary));
                                    });
                                ui.tooltip(&close_resp, "关闭窗口");
                                if close_resp.hovered() {
                                    ui.set_cursor(CursorIcon::Pointer);
                                }
                                if close_resp.clicked() {
                                    ui.request_close();
                                }
                            });
                        }
                    });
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
            if ota_is_ready {
                if let Some(live) = &mut self.live {
                    self.ota_restarting = true;
                    let _ = live.tx.send(Command::OtaRestartAndApply);
                    live.message = Some("正在重启并完成更新…".into());
                }
            } else {
                if state::dismiss_applied_ota_hint(&mut self.ota_hint) {
                    self.ota_hint_deadline = None;
                }
                self.goto(PageId::Settings(SettingsSection::About));
            }
        }
        if toggle_privacy {
            self.toggle_hide_accounts();
        }

        // Attach CPUI anchored popovers right after their trigger responses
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
        match page {
            PageId::Mcp => self
                .capabilities
                .iter()
                .find(|c| c.slot == "mcp")
                .map(|c| c.plugin_id.as_str()),
            PageId::Skills => self
                .capabilities
                .iter()
                .find(|c| c.slot == "skills")
                .map(|c| c.plugin_id.as_str()),
            PageId::Capability(id) => Some(id.as_str()),
            _ => None,
        }
    }

    fn render_nav_leaf_pill(
        &self,
        ui: &mut Ui<'_>,
        item: &NavItem,
        collapsed: bool,
        is_child: bool,
        disabled: bool,
    ) -> Option<SidebarNavAction> {
        let p = *self.palette();
        let active = !disabled && item.page == self.page;
        let show_icon = !is_child || collapsed;
        let icon = show_icon.then(|| nav_icon(&item.page, &self.capabilities));
        let nav_svg = if show_icon {
            self.nav_plugin_id(&item.page)
                .and_then(|pid| self.live.as_ref().and_then(|l| l.plugin_icon_svg(pid)))
                .and_then(crate::ui::svg_icon::parse_svg_icon)
        } else {
            None
        };
        let update_count = if item.page == PageId::Plugins {
            self.live
                .as_ref()
                .map(|l| l.plugin_update_count())
                .filter(|&n| n > 0)
        } else {
            None
        };

        let fg = if disabled {
            p.text_tertiary
        } else if active {
            p.on_primary_container
        } else if is_child {
            p.text_secondary
        } else {
            p.text_primary
        };
        let icon_fg = if disabled {
            p.text_tertiary
        } else if active {
            p.on_primary_container
        } else {
            p.text_secondary
        };
        let hover_bg = state_layer_hover(&p, active);
        let row_h = if is_child { 29.0 } else { 33.0 };
        let mx = if collapsed || !is_child { 10.0 } else { 0.0 };

        let (_, resp) = ui
            .row()
            .w_fill()
            .mx(mx)
            .min_h(row_h)
            .px(if collapsed { 0.0 } else { 11.0 })
            .py(4.0)
            .gap(8.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .items_center()
            .when(collapsed, |r| r.justify_center())
            .when(!collapsed, |r| r.justify_between())
            .when(disabled, |r| r.opacity(0.58))
            .when(active, |r| r.bg(c(p.primary_container)))
            .when(!active && !disabled, |r| r.hover(|s| s.bg(hover_bg)))
            .children_with_response(|ui| {
                ui.row().min_w(0.0).items_center().gap(10.0).children(|ui| {
                    if let Some(fallback_icon) = icon {
                        crate::ui::svg_icon::render_parsed_plugin_icon(
                            ui,
                            nav_svg.clone(),
                            fallback_icon,
                            16.0,
                            icon_fg,
                        );
                    }
                    if !collapsed {
                        let scale = if is_child {
                            type_scale::SUB
                        } else {
                            type_scale::BODY
                        };
                        label(ui, scale, fg, &item.label)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .truncate();
                    }
                });
                if !collapsed && disabled {
                    ui.icon(IconName::Lock)
                        .size(12.0)
                        .text_color(c(p.text_secondary));
                } else if !collapsed && let Some(count) = update_count {
                    ui.text(count)
                        .text_size(12.0)
                        .font_semibold()
                        .text_color(c(if active {
                            p.on_primary_container
                        } else {
                            p.accent_text
                        }));
                }
            });
        if collapsed {
            let tip = if disabled {
                format!("{} · 仅限本地实例", item.label)
            } else {
                item.label.clone()
            };
            ui.tooltip_with(&resp, &tip)
                .side(Side::Right)
                .align(Align::Center);
        } else if disabled {
            ui.tooltip_with(&resp, "仅限本地实例")
                .side(Side::Right)
                .align(Align::Center);
        }
        if disabled {
            if resp.hovered() {
                ui.set_cursor(CursorIcon::NotAllowed);
            }
            return None;
        }
        pointer_on_hover(ui, &resp);
        resp.clicked()
            .then(|| SidebarNavAction::Goto(item.page.clone()))
    }

    fn render_nav_group_block(
        &self,
        ui: &mut Ui<'_>,
        group: &NavGroup,
        collapsed: bool,
        is_remote: bool,
    ) -> Option<SidebarNavAction> {
        let p = *self.palette();
        let group_disabled = is_remote
            && (group.id.is_local_only() || group.children.iter().all(|c| c.page.is_local_only()));
        let has_active_child = !group_disabled && group.contains_page(&self.page);
        let group_id = group.id;
        let expanded = !group_disabled && self.expanded_groups.contains(&group_id);
        let hover_bg = state_layer_hover(&p, has_active_child && collapsed);

        if collapsed {
            let fg = if group_disabled {
                p.text_tertiary
            } else if has_active_child {
                p.on_primary_container
            } else {
                p.text_secondary
            };
            let (_, resp) = ui
                .row()
                .w_fill()
                .mx(10.0)
                .h(33.0)
                .rounded(size::COMPACT_TRACK_RADIUS)
                .center()
                .when(group_disabled, |r| r.opacity(0.58))
                .when(has_active_child, |r| r.bg(c(p.primary_container)))
                .when(!has_active_child && !group_disabled, |r| {
                    r.hover(|s| s.bg(hover_bg))
                })
                .children_with_response(|ui| {
                    render_nav_group_icon(ui, group_id, 16.0, fg);
                });
            let tip = if group_disabled {
                format!("{} · 仅限本地实例", group.label)
            } else {
                group.label.clone()
            };
            ui.tooltip_with(&resp, &tip)
                .side(Side::Right)
                .align(Align::Center);
            if group_disabled {
                if resp.hovered() {
                    ui.set_cursor(CursorIcon::NotAllowed);
                }
                return None;
            }
            pointer_on_hover(ui, &resp);
            return resp
                .clicked()
                .then(|| SidebarNavAction::Goto(group.default_page_for(is_remote)));
        }

        let parent_fg = if group_disabled {
            p.text_tertiary
        } else if has_active_child && !expanded {
            p.on_primary_container
        } else {
            p.text_primary
        };
        let parent_icon_fg = if group_disabled {
            p.text_tertiary
        } else if has_active_child && !expanded {
            p.on_primary_container
        } else {
            p.text_secondary
        };

        let mut clicked_header = false;
        let mut child_action: Option<SidebarNavAction> = None;
        ui.column().w_fill().gap(2.0).children(|ui| {
            let (_, resp) = ui
                .row()
                .w_fill()
                .mx(10.0)
                .min_h(33.0)
                .px(11.0)
                .py(4.0)
                .gap(8.0)
                .rounded(size::COMPACT_TRACK_RADIUS)
                .items_center()
                .justify_between()
                .when(group_disabled, |r| r.opacity(0.58))
                .when(has_active_child && !expanded, |r| {
                    r.bg(c(p.primary_container))
                })
                .when(!(has_active_child && !expanded) && !group_disabled, |r| {
                    r.hover(|s| s.bg(hover_bg))
                })
                .children_with_response(|ui| {
                    ui.row().min_w(0.0).items_center().gap(10.0).children(|ui| {
                        render_nav_group_icon(ui, group_id, 16.0, parent_icon_fg);
                        label(ui, type_scale::BODY, parent_fg, &group.label)
                            .font_weight(weight(if has_active_child { 600 } else { 500 }))
                            .truncate();
                    });
                    if group_disabled {
                        ui.icon(IconName::Lock)
                            .size(12.5)
                            .text_color(c(p.text_secondary));
                    } else {
                        ui.icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(13.0)
                        .text_color(c(parent_icon_fg));
                    }
                });
            if group_disabled {
                ui.tooltip_with(&resp, "仅限本地实例")
                    .side(Side::Right)
                    .align(Align::Center);
                if resp.hovered() {
                    ui.set_cursor(CursorIcon::NotAllowed);
                }
            } else {
                pointer_on_hover(ui, &resp);
                if resp.clicked() {
                    clicked_header = true;
                }
            }

            if expanded {
                ui.row()
                    .w_fill()
                    .pl(28.5)
                    .pr(10.0)
                    .py(2.0)
                    .gap(6.5)
                    .children(|ui| {
                        ui.column().h_fill().pt(2.0).pb(7.0).children(|ui| {
                            ui.column()
                                .w(1.0)
                                .h_fill()
                                .bg(c(p.outline_variant()))
                                .when(group_disabled, |r| r.opacity(0.58));
                        });
                        ui.column().w_fill().gap(2.0).children(|ui| {
                            for child in &group.children {
                                let child_disabled =
                                    group_disabled || (is_remote && child.page.is_local_only());
                                if let Some(act) = self.render_nav_leaf_pill(
                                    ui,
                                    child,
                                    false,
                                    true,
                                    child_disabled,
                                ) {
                                    child_action = Some(act);
                                }
                            }
                        });
                    });
            }
        });

        if let Some(act) = child_action {
            return Some(act);
        }
        if clicked_header {
            if group_id == NavGroupId::Settings && !expanded {
                return Some(SidebarNavAction::Goto(group.default_page_for(is_remote)));
            }
            return Some(SidebarNavAction::ToggleGroup(group_id));
        }
        None
    }

    /// 左侧两级可折叠导航抽屉（`228px` / `64px` 平滑宽度动画），底部固定设置组与服务异常胶囊。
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
            .map_or(InstanceConnectionState::Running, |live| {
                live.active_connection()
            });
        let gw_status = active_conn.status();
        let is_remote = self.is_remote_workspace();
        let hover_bg = state_layer_hover(&p, false);
        let mut nav_action: Option<SidebarNavAction> = None;
        let mut goto_gateway = false;

        ui.column()
            .w(rail_w)
            .h_fill()
            .justify_between()
            .overflow_hidden()
            .children(|ui| {
                // Scrollable main navigation list (borrows `self.nav` directly — zero per-frame node cloning)
                scroll_column(ui).py(6.0).gap(2.0).children(|ui| {
                    let mut prev_section: Option<NavSection> = None;
                    for node in self.nav.main_nodes() {
                        let sec = node.section();
                        if prev_section != Some(sec) {
                            if prev_section.is_some() {
                                if sec == NavSection::Extend {
                                    ui.column()
                                        .w_fill()
                                        .px(if effective_collapsed { 12.0 } else { 14.0 })
                                        .py(6.0)
                                        .children(|ui| {
                                            hairline_h(ui, &p);
                                        });
                                } else {
                                    ui.row().h(4.0);
                                }
                            }
                            if !effective_collapsed && let Some(heading) = sec.heading() {
                                ui.row().px(22.0).pt(2.0).pb(3.0).children(|ui| {
                                    ui.text(heading)
                                        .text_size(11.5)
                                        .font_medium()
                                        .line_height(16.0)
                                        .text_color(c(p.text_tertiary))
                                        .truncate();
                                });
                            }
                            prev_section = Some(sec);
                        }
                        let act = match node {
                            NavNode::Item(item) => self.render_nav_leaf_pill(
                                ui,
                                item,
                                effective_collapsed,
                                false,
                                is_remote && item.page.is_local_only(),
                            ),
                            NavNode::Group(group) => self.render_nav_group_block(
                                ui,
                                group,
                                effective_collapsed,
                                is_remote,
                            ),
                        };
                        if act.is_some() {
                            nav_action = act;
                        }
                    }
                });

                // Pinned footer: divider + Settings group + optional gateway alert pill
                ui.column()
                    .w_fill()
                    .pt(6.0)
                    .pb(10.0)
                    .gap(6.0)
                    .children(|ui| {
                        hairline_h(ui, &p);
                        for node in self.nav.footer_nodes() {
                            let act = match node {
                                NavNode::Item(item) => self.render_nav_leaf_pill(
                                    ui,
                                    item,
                                    effective_collapsed,
                                    false,
                                    is_remote && item.page.is_local_only(),
                                ),
                                NavNode::Group(group) => self.render_nav_group_block(
                                    ui,
                                    group,
                                    effective_collapsed,
                                    is_remote,
                                ),
                            };
                            if act.is_some() {
                                nav_action = act;
                            }
                        }

                        if active_conn != InstanceConnectionState::Running {
                            let alert_text = match active_conn {
                                InstanceConnectionState::SafeMode => "运行受限",
                                InstanceConnectionState::Disconnected => {
                                    if is_remote {
                                        "当前服务器未连接"
                                    } else {
                                        "本地服务未连接"
                                    }
                                }
                                InstanceConnectionState::Stopped => "本地服务已停止",
                                InstanceConnectionState::Connecting => "正在连接…",
                                InstanceConnectionState::Running => "",
                            };
                            let pill_bg = if p.is_translucent() {
                                c_alpha(p.canvas, if p.is_dark() { 0.45 } else { 0.68 })
                            } else {
                                c(p.surface_container_high)
                            };
                            let (_, resp) = ui
                                .row()
                                .w_fill()
                                .mx(10.0)
                                .h(32.0)
                                .px(if effective_collapsed { 0.0 } else { 12.0 })
                                .gap(8.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(pill_bg)
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .when(effective_collapsed, |r| r.justify_center())
                                .children_with_response(|ui| {
                                    dot(ui, &p, gw_status);
                                    if !effective_collapsed {
                                        ui.text(alert_text)
                                            .text_size(12.0)
                                            .font_medium()
                                            .text_color(c(if gw_status == Status::Error {
                                                p.error
                                            } else {
                                                p.text_secondary
                                            }))
                                            .truncate();
                                    }
                                });
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() {
                                goto_gateway = true;
                            }
                        }
                    });
            });

        if let Some(action) = nav_action {
            match action {
                SidebarNavAction::Goto(page) => {
                    self.goto(page);
                    self.drawer = false;
                }
                SidebarNavAction::ToggleGroup(group_id) => {
                    self.toggle_nav_group(group_id);
                }
            }
        }
        if goto_gateway {
            self.goto(PageId::Gateway);
        }
    }
}
