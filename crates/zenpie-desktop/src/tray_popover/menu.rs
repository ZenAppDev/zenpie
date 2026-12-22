use crate::ui::components::ContainerDynExt;
use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;

use crate::prefs::DesktopPrefs;
use crate::tokens::clamp_text_scale;
use crate::tray::{
    QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, TrayAnchor, TrayEvent, TrayStore,
    TrayUpdatePhase, compute_quick_menu_placement, format_endpoint_url, logical_rect_to_physical,
    tray_gateway_menu_label, tray_update_phase_label,
};
use crate::ui::components::{c, c_alpha, pointer_on_hover, state_layer_hover, weight};

use super::{
    PopoverDismissCallback, PopoverEventCallback, PopupWindowController, popup_border_color,
    popup_gradient, popup_surface_alpha, status_dot_color,
};

pub fn desired_quick_menu_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (252.0 * (0.72 + 0.28 * scale))
        .round()
        .clamp(QUICK_MENU_MIN_HEIGHT, QUICK_MENU_MAX_HEIGHT)
}

pub struct TrayMenuView {
    popup: PopupWindowController,
    #[cfg(test)]
    pub(super) rendered_labels: Vec<String>,
}

impl std::fmt::Debug for TrayMenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayMenuView")
            .field("dismissed", &self.popup.dismissed)
            .finish_non_exhaustive()
    }
}

impl TrayMenuView {
    pub fn new(
        store: TrayStore,
        prefs: DesktopPrefs,
        on_event: PopoverEventCallback,
        on_dismiss: PopoverDismissCallback,
    ) -> Self {
        Self {
            popup: PopupWindowController::new(store, prefs, on_event, on_dismiss),
            #[cfg(test)]
            rendered_labels: Vec::new(),
        }
    }

    pub fn with_anchor(mut self, anchor: TrayAnchor) -> Self {
        self.popup.anchor = Some(anchor);
        self
    }

    pub fn set_prefs(&mut self, prefs: DesktopPrefs) {
        self.popup.prefs = prefs;
    }

    fn target_physical_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let anchor = self.popup.anchor?;
        let desired_h = desired_quick_menu_height(self.popup.prefs.text_scale);
        let placed = compute_quick_menu_placement(&anchor, desired_h);
        Some(logical_rect_to_physical(placed.bounds, anchor.scale_factor))
    }

    fn emit(&self, event: TrayEvent) {
        self.popup.emit(event);
    }

    fn dismiss(&mut self, ui: &mut Ui<'_>) {
        self.popup.dismiss(ui);
    }

    fn copy_endpoint(&mut self, url: String, ui: &mut Ui<'_>) {
        self.popup
            .copy_endpoint(url, Duration::from_millis(1600), ui);
    }

    fn icon_slot(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
        ui.row().w(16.0).center().show(f);
    }

    pub fn render_ui(&mut self, ui: &mut Ui<'_>) {
        let target_rect = self.target_physical_rect();
        if !self.popup.poll_window_lifecycle(ui, target_rect, true) {
            return;
        }

        let snap = self.popup.current_snapshot();
        let system_is_dark = ui.theme().is_dark();
        let p = self.popup.prefs.resolve_palette(system_is_dark);
        self.popup.sync_backdrop(ui, &p);
        let hover_bg = state_layer_hover(&p, false);
        let primary_hover = state_layer_hover(&p, true);
        let danger_hover = c_alpha(p.error, if p.is_dark() { 0.16 } else { 0.10 });

        let url = format_endpoint_url(&snap.summary.gateway_addr);
        let gateway_label = tray_gateway_menu_label(&snap.summary, snap.gateway_busy);
        let update_label = tray_update_phase_label(&snap.summary, &snap.update_phase);
        let update_busy = snap.update_phase.is_busy();
        let has_update = snap.summary.update_version.is_some()
            || matches!(
                snap.update_phase,
                TrayUpdatePhase::Downloading { .. }
                    | TrayUpdatePhase::Applying { .. }
                    | TrayUpdatePhase::Ready { .. }
            );
        let copied = self.popup.copied_endpoint;
        let dot_color = status_dot_color(&p, &snap);

        let is_windows = cfg!(target_os = "windows");
        let frosted_alpha = popup_surface_alpha(&p, true, is_windows);
        let grad = popup_gradient(&p, is_windows);
        let solid_bg = c_alpha(p.elevated, frosted_alpha);
        let border = popup_border_color(&p, is_windows);

        let mut open_main = false;
        let mut toggle_gw = false;
        let mut copy_url = false;
        let mut update_now = false;
        let mut quit_ui = false;
        let mut quit_all = false;
        let copy_label = if copied {
            "已复制服务地址"
        } else {
            "复制服务地址"
        };
        #[cfg(test)]
        {
            self.rendered_labels = vec![
                "打开 ZenPie 主窗口".into(),
                gateway_label.clone(),
                copy_label.into(),
                update_label.clone(),
                "仅退出界面".into(),
                "保持本地服务在后台运行".into(),
                "全部退出（含本地服务）".into(),
            ];
        }

        ui.column()
            .w_fill()
            .h_fill()
            .rounded(14.0)
            .overflow_hidden()
            .border(1.0, border)
            .when_some(grad, |col, g| col.bg_gradient(g))
            .when(grad.is_none(), |col| col.bg(solid_bg))
            .p(6.0)
            .gap(2.0)
            .show(|ui| {
                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .hover(|s| s.bg(primary_hover))
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show_with_response(|ui| {
                        ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                            Self::icon_slot(ui, |ui| {
                                ui.icon(IconName::Modules)
                                    .size(14.0)
                                    .text_color(c(p.accent_text));
                            });
                            ui.text("打开 ZenPie 主窗口")
                                .text_size(13.0)
                                .font_weight(weight(600))
                                .text_color(c(p.text_primary))
                                .truncate();
                        });
                        ui.icon(IconName::ArrowRight)
                            .size(12.0)
                            .text_color(c(p.text_tertiary));
                    });
                pointer_on_hover(ui, &resp);
                if resp.clicked() {
                    open_main = true;
                }

                let gw_busy = snap.gateway_busy;
                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .when(!gw_busy, |r| r.hover(|s| s.bg(hover_bg)))
                    .when(gw_busy, |r| r.opacity(0.65))
                    .items_center()
                    .gap(8.0)
                    .show_with_response(|ui| {
                        Self::icon_slot(ui, |ui| {
                            ui.row().size(7.0, 7.0).rounded_full().bg(c(dot_color));
                        });
                        ui.text(&gateway_label)
                            .w_fill()
                            .text_size(12.5)
                            .font_weight(weight(500))
                            .tabular_nums(true)
                            .text_color(c(if gw_busy {
                                p.text_secondary
                            } else {
                                p.text_primary
                            }))
                            .truncate();
                    });
                if !gw_busy {
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        toggle_gw = true;
                    }
                }

                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .hover(|s| s.bg(hover_bg))
                    .items_center()
                    .gap(8.0)
                    .show_with_response(|ui| {
                        Self::icon_slot(ui, |ui| {
                            ui.icon(if copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            })
                            .size(13.0)
                            .text_color(c(if copied {
                                p.ok
                            } else {
                                p.text_secondary
                            }));
                        });
                        ui.text(copy_label)
                            .w_fill()
                            .text_size(12.5)
                            .font_weight(weight(500))
                            .text_color(c(if copied { p.ok } else { p.text_primary }))
                            .truncate();
                    });
                pointer_on_hover(ui, &resp);
                if resp.clicked() {
                    copy_url = true;
                }

                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .when(has_update && !update_busy, |r| r.bg(c(p.primary_container)))
                    .when(!update_busy, |r| {
                        r.hover(|s| s.bg(if has_update { primary_hover } else { hover_bg }))
                    })
                    .when(update_busy, |r| r.opacity(0.65))
                    .items_center()
                    .gap(8.0)
                    .show_with_response(|ui| {
                        Self::icon_slot(ui, |ui| {
                            ui.icon(IconName::Refresh).size(13.0).text_color(c(
                                if has_update && !update_busy {
                                    p.on_primary_container
                                } else if has_update {
                                    p.accent_text
                                } else {
                                    p.text_secondary
                                },
                            ));
                        });
                        ui.text(&update_label)
                            .w_fill()
                            .text_size(12.5)
                            .font_weight(weight(if has_update { 600 } else { 500 }))
                            .text_color(c(if update_busy {
                                p.text_secondary
                            } else if has_update {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            }))
                            .truncate();
                    });
                if !update_busy {
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        update_now = true;
                    }
                }

                ui.row().w_fill().px(8.0).py(4.0).show(|ui| {
                    ui.row()
                        .w_fill()
                        .h(1.0)
                        .bg(c_alpha(p.hairline, if p.is_dark() { 0.70 } else { 0.85 }));
                });

                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .min_h(46.0)
                    .px(10.0)
                    .py(6.0)
                    .rounded(10.0)
                    .hover(|s| s.bg(hover_bg))
                    .items_center()
                    .gap(8.0)
                    .show_with_response(|ui| {
                        Self::icon_slot(ui, |ui| {
                            ui.icon(IconName::EyeOff)
                                .size(13.0)
                                .text_color(c(p.text_secondary));
                        });
                        ui.column().w_fill().gap(2.0).show(|ui| {
                            ui.text("仅退出界面")
                                .w_fill()
                                .text_size(12.5)
                                .font_weight(weight(500))
                                .line_height(17.0)
                                .text_color(c(p.text_primary))
                                .truncate();
                            ui.text("保持本地服务在后台运行")
                                .w_fill()
                                .text_size(11.5)
                                .line_height(15.0)
                                .text_color(c(p.text_secondary))
                                .truncate();
                        });
                    });
                pointer_on_hover(ui, &resp);
                if resp.clicked() {
                    quit_ui = true;
                }

                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .hover(|s| s.bg(danger_hover))
                    .items_center()
                    .gap(8.0)
                    .show_with_response(|ui| {
                        Self::icon_slot(ui, |ui| {
                            ui.icon(IconName::Close).size(13.0).text_color(c(p.error));
                        });
                        ui.text("全部退出（含本地服务）")
                            .w_fill()
                            .text_size(12.5)
                            .font_weight(weight(500))
                            .text_color(c(p.error))
                            .truncate();
                    });
                pointer_on_hover(ui, &resp);
                if resp.clicked() {
                    quit_all = true;
                }
            });

        if open_main {
            self.emit(TrayEvent::OpenMainWindow(None));
            self.dismiss(ui);
        } else if toggle_gw {
            self.emit(TrayEvent::ToggleGateway);
        } else if copy_url {
            self.copy_endpoint(url, ui);
        } else if update_now {
            self.emit(TrayEvent::UpdateNow);
        } else if quit_ui {
            self.emit(TrayEvent::QuitUiOnly);
            self.dismiss(ui);
        } else if quit_all {
            self.emit(TrayEvent::QuitAll);
            self.dismiss(ui);
        }
    }
}
