use crate::ui::components::ContainerDynExt;
use cpui::{Align, Container, Font, Response, Side, Ui};
use cpui_icons::IconName;

use crate::tokens::Palette;
use crate::tray::{
    OpenButtonPlacement, POPOVER_WIDTH, QUICK_MENU_WIDTH, TrayEvent, TraySnapshot, TrayUpdatePhase,
    format_endpoint_url, open_button_placement,
};
use crate::ui::components::{c, c_alpha, pointer_on_hover, state_layer_hover, weight};

use super::{
    PopoverTab, TrayPopoverView, normalize_tab, status_dot_color, strip_leading_v, visible_tabs,
};

fn render_refresh_icon_button(ui: &mut Ui<'_>, p: &Palette, hover_bg: cpui::Color) -> bool {
    let (_, ref_resp) = ui
        .row()
        .size(28.0, 28.0)
        .rounded_full()
        .hover(|s| s.bg(hover_bg))
        .center()
        .show_with_response(|ui| {
            ui.icon(IconName::Refresh)
                .size(13.0)
                .text_color(c(p.text_secondary));
        });
    ui.tooltip(&ref_resp, "刷新状态");
    pointer_on_hover(ui, &ref_resp);
    ref_resp.clicked()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PagerAction {
    None,
    Prev,
    Next,
}

const TAB_TEXT_SIZE: f32 = 12.5;
const TAB_LINE_HEIGHT: f32 = 16.0;
const TAB_ICON_SIZE: f32 = 13.0;
const TAB_GAP: f32 = 5.0;
const TAB_PAD_X: f32 = 8.0;
const TAB_ACTIVE_WEIGHT: u16 = 600;
const TAB_IDLE_WEIGHT: u16 = 500;
const TRACK_OUTER_PAD_X: f32 = 16.0;
const TRACK_PAD: f32 = 3.0;
const TRACK_BORDER: f32 = 1.0;
const TRACK_GAP: f32 = 2.0;

fn tab_natural_width(ui: &Ui<'_>, tab: PopoverTab, icon: bool, pad_x: f32) -> f32 {
    let text_size = ui.theme().text_size(TAB_TEXT_SIZE);
    let active_w = ui.font_system().measure(
        Font::ui(text_size).weight(weight(TAB_ACTIVE_WEIGHT)),
        tab.label(),
    );
    let idle_w = ui.font_system().measure(
        Font::ui(text_size).weight(weight(TAB_IDLE_WEIGHT)),
        tab.label(),
    );
    let label = active_w.max(idle_w).ceil() + 2.0;
    pad_x * 2.0 + label + if icon { TAB_ICON_SIZE + TAB_GAP } else { 0.0 }
}

impl TrayPopoverView {
    pub(super) fn render_pager(
        ui: &mut Ui<'_>,
        p: &Palette,
        page: usize,
        total_pages: usize,
    ) -> PagerAction {
        if total_pages <= 1 {
            return PagerAction::None;
        }
        let hover_bg = state_layer_hover(p, false);
        let can_prev = page > 0;
        let can_next = page + 1 < total_pages;
        let mut action = PagerAction::None;

        ui.row()
            .h(22.0)
            .px(2.0)
            .rounded_full()
            .bg(c_alpha(
                p.surface_container_high,
                if p.is_dark() { 0.72 } else { 0.88 },
            ))
            .items_center()
            .gap(2.0)
            .show(|ui| {
                let (_, prev_resp) = ui
                    .row()
                    .size(18.0, 18.0)
                    .rounded_full()
                    .center()
                    .when(can_prev, |r| r.hover(|s| s.bg(hover_bg)))
                    .when(!can_prev, |r| r.opacity(0.35))
                    .show_with_response(|ui| {
                        ui.icon(IconName::ChevronLeft)
                            .size(11.0)
                            .text_color(c(p.text_secondary));
                    });
                if can_prev {
                    pointer_on_hover(ui, &prev_resp);
                    if prev_resp.clicked() {
                        action = PagerAction::Prev;
                    }
                }

                ui.row().px(4.0).items_center().show(|ui| {
                    ui.text(format_args!("{}/{}", page + 1, total_pages))
                        .text_size(11.0)
                        .font_weight(weight(500))
                        .tabular_nums(true)
                        .text_color(c(p.text_secondary))
                        .truncate();
                });

                let (_, next_resp) = ui
                    .row()
                    .size(18.0, 18.0)
                    .rounded_full()
                    .center()
                    .when(can_next, |r| r.hover(|s| s.bg(hover_bg)))
                    .when(!can_next, |r| r.opacity(0.35))
                    .show_with_response(|ui| {
                        ui.icon(IconName::ChevronRight)
                            .size(11.0)
                            .text_color(c(p.text_secondary));
                    });
                if can_next {
                    pointer_on_hover(ui, &next_resp);
                    if next_resp.clicked() {
                        action = PagerAction::Next;
                    }
                }
            });

        action
    }

    pub(super) fn render_status_dot(ui: &mut Ui<'_>, color: u32) {
        ui.row().size(7.0, 7.0).rounded_full().bg(c(color));
    }

    pub(super) fn tonal_panel<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette) -> Container<'u, 'a> {
        let alpha = if p.is_dark() { 0.86 } else { 0.96 };
        let border_alpha = if p.is_dark() { 0.72 } else { 0.88 };
        ui.column()
            .w_fill()
            .rounded(12.0)
            .bg(c_alpha(p.elevated, alpha))
            .border(1.0, c_alpha(p.hairline, border_alpha))
    }

    fn status_pill_label(snap: &TraySnapshot) -> &'static str {
        if snap.gateway_busy {
            "处理中"
        } else if snap.summary.gateway_running {
            "运行中"
        } else {
            "已暂停"
        }
    }

    fn open_main_button(&mut self, ui: &mut Ui<'_>, p: &Palette) {
        let hover_bg = state_layer_hover(p, true);
        let (_, resp) = ui
            .row()
            .h(30.0)
            .px(12.0)
            .rounded_full()
            .bg(c(p.primary_container))
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .gap(5.0)
            .show_with_response(|ui| {
                ui.text("打开主窗口")
                    .text_size(12.5)
                    .font_weight(weight(500))
                    .line_height(16.0)
                    .text_color(c(p.on_primary_container))
                    .truncate();
                ui.icon(IconName::ArrowRight)
                    .size(12.0)
                    .text_color(c(p.on_primary_container));
            });
        pointer_on_hover(ui, &resp);
        #[cfg(test)]
        {
            self.test_probes.open_main_button_rect = Some(resp.rect());
        }
        if resp.clicked() {
            self.emit(TrayEvent::OpenMainWindow(None));
            self.dismiss(ui);
        }
    }

    pub(super) fn render_header(&mut self, ui: &mut Ui<'_>, p: &Palette, snap: &TraySnapshot) {
        let hover_bg = state_layer_hover(p, false);
        let brand_bmp = if p.is_dark() {
            self.brand_dark.clone()
        } else {
            self.brand_light.clone()
        };
        let url = format_endpoint_url(&snap.summary.gateway_addr);
        let place_open_in_header =
            open_button_placement(self.anchor_edge) == OpenButtonPlacement::Header;
        let dot_col = status_dot_color(p, snap);
        let status_pill_bg = c_alpha(dot_col, if p.is_dark() { 0.18 } else { 0.12 });
        let copied = self.popup.copied_endpoint;

        let mut copy_clicked = false;
        let mut refresh_clicked = false;
        let mut open_main_clicked = false;

        ui.row()
            .w_fill()
            .h(48.0)
            .px(16.0)
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| {
                ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                    if let Some(bmp) = &brand_bmp {
                        ui.image(bmp).size(20.0, 20.0);
                    }
                    ui.text("ZenPie")
                        .text_size(15.0)
                        .font_weight(weight(600))
                        .line_height(20.0)
                        .text_color(c(p.text_primary))
                        .truncate();

                    ui.row()
                        .h(22.0)
                        .px(8.0)
                        .rounded_full()
                        .bg(status_pill_bg)
                        .items_center()
                        .gap(5.0)
                        .show(|ui| {
                            ui.row().size(6.0, 6.0).rounded_full().bg(c(dot_col));
                            ui.text(Self::status_pill_label(snap))
                                .text_size(11.5)
                                .font_weight(weight(500))
                                .line_height(15.0)
                                .text_color(c(dot_col))
                                .truncate();
                        });

                    if snap.demo_mode {
                        ui.row()
                            .h(20.0)
                            .px(6.0)
                            .rounded_full()
                            .bg(c_alpha(p.surface_container_high, 0.75))
                            .items_center()
                            .show(|ui| {
                                ui.text("演示")
                                    .text_size(11.0)
                                    .text_color(c(p.text_tertiary))
                                    .truncate();
                            });
                    }
                });

                ui.row().items_center().gap(6.0).show(|ui| {
                    if place_open_in_header {
                        let (_, copy_resp) =
                            ui.row()
                                .size(28.0, 28.0)
                                .rounded_full()
                                .hover(|s| s.bg(hover_bg))
                                .center()
                                .show_with_response(|ui| {
                                    ui.icon(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(13.0)
                                    .text_color(c(if copied { p.ok } else { p.text_secondary }));
                                });
                        ui.tooltip(
                            &copy_resp,
                            if copied {
                                "已复制服务地址"
                            } else {
                                "复制服务地址"
                            },
                        );
                        pointer_on_hover(ui, &copy_resp);
                        if copy_resp.clicked() {
                            copy_clicked = true;
                        }

                        if render_refresh_icon_button(ui, p, hover_bg) {
                            refresh_clicked = true;
                        }

                        let primary_hover = state_layer_hover(p, true);
                        let (_, open_resp) = ui
                            .row()
                            .h(30.0)
                            .px(12.0)
                            .rounded_full()
                            .bg(c(p.primary_container))
                            .hover(|s| s.bg(primary_hover))
                            .items_center()
                            .gap(5.0)
                            .show_with_response(|ui| {
                                ui.text("打开主窗口")
                                    .text_size(12.5)
                                    .font_weight(weight(500))
                                    .line_height(16.0)
                                    .text_color(c(p.on_primary_container))
                                    .truncate();
                                ui.icon(IconName::ArrowRight)
                                    .size(12.0)
                                    .text_color(c(p.on_primary_container));
                            });
                        pointer_on_hover(ui, &open_resp);
                        #[cfg(test)]
                        {
                            self.test_probes.open_main_button_rect = Some(open_resp.rect());
                        }
                        if open_resp.clicked() {
                            open_main_clicked = true;
                        }
                    } else {
                        let pill_bg = c_alpha(
                            p.surface_container_high,
                            if p.is_dark() { 0.78 } else { 0.88 },
                        );
                        let (_, copy_resp) =
                            ui.row()
                                .h(28.0)
                                .when(copied, |r| r.px(10.0).bg(pill_bg).gap(5.0))
                                .when(!copied, |r| r.w(28.0).justify_center())
                                .rounded_full()
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .show_with_response(|ui| {
                                    ui.icon(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(13.0)
                                    .text_color(c(if copied { p.ok } else { p.text_secondary }));
                                    if copied {
                                        ui.text("已复制")
                                            .text_size(11.5)
                                            .font_weight(weight(500))
                                            .line_height(15.0)
                                            .text_color(c(p.ok))
                                            .truncate();
                                    }
                                });
                        if !copied {
                            ui.tooltip(&copy_resp, "复制服务地址");
                        }
                        pointer_on_hover(ui, &copy_resp);
                        if copy_resp.clicked() {
                            copy_clicked = true;
                        }

                        if render_refresh_icon_button(ui, p, hover_bg) {
                            refresh_clicked = true;
                        }
                    }
                });
            });

        if copy_clicked {
            self.copy_endpoint(url, ui);
        }
        if refresh_clicked {
            self.emit(TrayEvent::RefreshNow);
        }
        if open_main_clicked {
            self.emit(TrayEvent::OpenMainWindow(None));
            self.dismiss(ui);
        }
    }

    pub(super) fn render_tabs(&mut self, ui: &mut Ui<'_>, p: &Palette, snap: &TraySnapshot) {
        let tabs = visible_tabs(snap.summary.mcp_enabled, snap.summary.skills_enabled);
        let active_tab = normalize_tab(
            self.tab,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        let track_bg = c_alpha(
            p.surface_container_high,
            if p.is_dark() { 0.72 } else { 0.84 },
        );
        let track_border = c_alpha(p.hairline, if p.is_dark() { 0.45 } else { 0.65 });
        let hover_bg = state_layer_hover(p, false);
        let mut picked = None;

        let track_inner_width = ui.window_size().0.max(POPOVER_WIDTH)
            - 2.0 * (TRACK_OUTER_PAD_X + TRACK_PAD + TRACK_BORDER);
        let gaps = TRACK_GAP * tabs.len().saturating_sub(1) as f32;
        let tiers = [
            (true, TAB_PAD_X),
            (true, 6.0),
            (false, TAB_PAD_X),
            (false, 4.0),
        ];
        let (show_icons, pad_x, widths) = tiers
            .into_iter()
            .find_map(|(icons, pad)| {
                let ws: Vec<f32> = tabs
                    .iter()
                    .map(|tab| tab_natural_width(ui, *tab, icons, pad))
                    .collect();
                (ws.iter().sum::<f32>() + gaps <= track_inner_width).then_some((icons, pad, ws))
            })
            .unwrap_or_else(|| {
                let ws = tabs
                    .iter()
                    .map(|tab| tab_natural_width(ui, *tab, false, 4.0))
                    .collect();
                (false, 4.0, ws)
            });

        ui.column()
            .w_fill()
            .px(TRACK_OUTER_PAD_X)
            .pb(10.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .h(36.0)
                    .p(TRACK_PAD)
                    .rounded_full()
                    .bg(track_bg)
                    .border(TRACK_BORDER, track_border)
                    .items_center()
                    .gap(TRACK_GAP)
                    .show(|ui| {
                        for (tab, natural) in tabs.into_iter().zip(widths) {
                            let is_active = tab == active_tab;
                            let fg = if is_active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            };
                            let (_, resp) = ui
                                .row()
                                .w_fill()
                                .min_w(natural)
                                .h(28.0)
                                .px(pad_x)
                                .rounded_full()
                                .when(is_active, |r| r.bg(c(p.primary_container)))
                                .when(!is_active, |r| r.hover(|s| s.bg(hover_bg)))
                                .items_center()
                                .justify_center()
                                .gap(TAB_GAP)
                                .show_with_response(|ui| {
                                    if show_icons {
                                        ui.icon(tab.icon()).size(TAB_ICON_SIZE).text_color(c(fg));
                                    }
                                    ui.text(tab.label())
                                        .text_size(TAB_TEXT_SIZE)
                                        .font_weight(weight(if is_active {
                                            TAB_ACTIVE_WEIGHT
                                        } else {
                                            TAB_IDLE_WEIGHT
                                        }))
                                        .line_height(TAB_LINE_HEIGHT)
                                        .text_color(c(fg))
                                        .truncate();
                                });
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() {
                                picked = Some(tab);
                            }
                        }
                    });
            });

        if let Some(tab) = picked {
            self.select_tab(tab, snap);
        }
    }

    pub(super) fn render_footer(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &TraySnapshot,
    ) -> Option<Response> {
        let hover_bg = state_layer_hover(p, false);
        let danger_hover = c_alpha(p.error, if p.is_dark() { 0.16 } else { 0.10 });
        let place_open_in_footer =
            open_button_placement(self.anchor_edge) == OpenButtonPlacement::Footer;

        let left_status = match &snap.update_phase {
            TrayUpdatePhase::Downloading { version } => {
                format!("正在下载 v{}…", strip_leading_v(version))
            }
            TrayUpdatePhase::Applying { version } => {
                format!("正在重启更新 v{}…", strip_leading_v(version))
            }
            TrayUpdatePhase::Ready { version } => {
                format!("v{} 已就绪", strip_leading_v(version))
            }
            _ => {
                if let Some(ver) = snap.summary.update_version.as_deref() {
                    format!("有新版本 v{}", strip_leading_v(ver))
                } else if snap.summary.gateway_running {
                    "运行中".into()
                } else {
                    "已暂停".into()
                }
            }
        };

        let footer_bg = c_alpha(p.surface_container, if p.is_dark() { 0.42 } else { 0.56 });
        let divider_col = c_alpha(p.hairline, if p.is_dark() { 0.55 } else { 0.72 });
        let has_update = snap.summary.update_version.is_some();
        let update_busy = snap.update_phase.is_busy();
        let footer_label = if has_update || update_busy {
            left_status
        } else {
            format!("{left_status} · v{}", strip_leading_v(&snap.version))
        };

        let mut trigger_update = false;
        let mut quit_ui_clicked = false;
        let mut quit_all_clicked = false;
        let mut quit_trigger = None;

        let (_, footer_resp) = ui.column().w_fill().show_with_response(|ui| {
            ui.row().w_fill().h(1.0).bg(divider_col);
            ui.row()
                .w_fill()
                .h(45.0)
                .px(16.0)
                .bg(footer_bg)
                .items_center()
                .justify_between()
                .gap(10.0)
                .show(|ui| {
                    let update_pill_hover = state_layer_hover(p, has_update);
                    let (_, status_resp) = ui
                        .row()
                        .w_fill()
                        .h(28.0)
                        .px(if has_update { 10.0 } else { 6.0 })
                        .rounded_full()
                        .when(has_update, |r| r.bg(c(p.primary_container)))
                        .hover(|s| s.bg(update_pill_hover))
                        .items_center()
                        .gap(6.0)
                        .show_with_response(|ui| {
                            Self::render_status_dot(
                                ui,
                                if has_update {
                                    p.on_primary_container
                                } else {
                                    status_dot_color(p, snap)
                                },
                            );
                            ui.text(&footer_label)
                                .w_fill()
                                .text_size(12.0)
                                .font_weight(weight(if has_update { 500 } else { 400 }))
                                .tabular_nums(true)
                                .text_color(c(if has_update {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                }))
                                .truncate();
                        });
                    pointer_on_hover(ui, &status_resp);
                    if status_resp.clicked() && !update_busy {
                        trigger_update = true;
                    }

                    if place_open_in_footer {
                        ui.row().items_center().gap(6.0).show(|ui| {
                            self.open_main_button(ui, p);
                            let (_, q_resp) = ui
                                .row()
                                .h(30.0)
                                .px(10.0)
                                .rounded_full()
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .gap(3.0)
                                .show_with_response(|ui| {
                                    ui.text("退出")
                                        .text_size(12.5)
                                        .font_weight(weight(500))
                                        .text_color(c(p.text_secondary))
                                        .truncate();
                                    ui.icon(IconName::ChevronDown)
                                        .size(11.0)
                                        .text_color(c(p.text_tertiary));
                                });
                            pointer_on_hover(ui, &q_resp);
                            quit_trigger = Some(q_resp);
                        });
                    } else {
                        ui.row().items_center().gap(4.0).show(|ui| {
                            let (_, ui_resp) = ui
                                .row()
                                .h(28.0)
                                .px(9.0)
                                .rounded_full()
                                .hover(|s| s.bg(hover_bg))
                                .center()
                                .show_with_response(|ui| {
                                    ui.text("仅退出界面")
                                        .text_size(12.0)
                                        .font_weight(weight(500))
                                        .text_color(c(p.text_secondary))
                                        .truncate();
                                });
                            pointer_on_hover(ui, &ui_resp);
                            if ui_resp.clicked() {
                                quit_ui_clicked = true;
                            }

                            let (_, all_resp) = ui
                                .row()
                                .h(28.0)
                                .px(9.0)
                                .rounded_full()
                                .hover(|s| s.bg(danger_hover))
                                .center()
                                .show_with_response(|ui| {
                                    ui.text("全部退出")
                                        .text_size(12.0)
                                        .font_weight(weight(500))
                                        .text_color(c(p.error))
                                        .truncate();
                                });
                            pointer_on_hover(ui, &all_resp);
                            if all_resp.clicked() {
                                quit_all_clicked = true;
                            }
                        });
                    }
                });
        });
        #[cfg(test)]
        {
            self.test_probes.footer_rect = Some(footer_resp.rect());
        }
        #[cfg(not(test))]
        let _ = footer_resp;

        if trigger_update {
            self.emit(TrayEvent::UpdateNow);
        }
        if quit_ui_clicked {
            self.emit(TrayEvent::QuitUiOnly);
            self.dismiss(ui);
        }
        if quit_all_clicked {
            self.emit(TrayEvent::QuitAll);
            self.dismiss(ui);
        }

        quit_trigger
    }

    pub(super) fn render_quit_menu_popover(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        trigger: &Response,
    ) {
        let hover_bg = state_layer_hover(p, false);
        let danger_hover = c_alpha(p.error, if p.is_dark() { 0.16 } else { 0.10 });
        let mut picked: Option<TrayEvent> = None;

        ui.popover(trigger)
            .side(Side::Top)
            .align(Align::End)
            .w(QUICK_MENU_WIDTH)
            .children(|ui| {
                ui.column().w_fill().gap(2.0).show(|ui| {
                    let (_, ui_resp) = ui
                        .column()
                        .w_fill()
                        .px(10.0)
                        .py(8.0)
                        .rounded(8.0)
                        .hover(|s| s.bg(hover_bg))
                        .gap(2.0)
                        .show_with_response(|ui| {
                            ui.text("仅退出界面")
                                .text_size(12.5)
                                .font_weight(weight(500))
                                .text_color(c(p.text_primary))
                                .truncate();
                            ui.text("保持本地服务运行，AI 工具不受影响")
                                .text_size(11.5)
                                .text_color(c(p.text_secondary))
                                .truncate();
                        });
                    pointer_on_hover(ui, &ui_resp);
                    if ui_resp.clicked() {
                        picked = Some(TrayEvent::QuitUiOnly);
                        ui.close_popover();
                    }

                    ui.row().w_fill().px(8.0).py(2.0).show(|ui| {
                        ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, 0.75));
                    });

                    let (_, all_resp) = ui
                        .column()
                        .w_fill()
                        .px(10.0)
                        .py(8.0)
                        .rounded(8.0)
                        .hover(|s| s.bg(danger_hover))
                        .gap(2.0)
                        .show_with_response(|ui| {
                            ui.text("全部退出（含本地服务）")
                                .text_size(12.5)
                                .font_weight(weight(500))
                                .text_color(c(p.error))
                                .truncate();
                            ui.text("停止本地服务并完全退出 ZenPie")
                                .text_size(11.5)
                                .text_color(c(p.text_secondary))
                                .truncate();
                        });
                    pointer_on_hover(ui, &all_resp);
                    if all_resp.clicked() {
                        picked = Some(TrayEvent::QuitAll);
                        ui.close_popover();
                    }
                });
            });

        if let Some(ev) = picked {
            self.emit(ev);
            self.dismiss(ui);
        }
    }
}
