use crate::ui::components::ContainerDynExt;
use std::time::Duration;

use cpui::{Color, Ui};
use cpui_icons::IconName;

use crate::tray_popup::{
    QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, TrayAnchor, compute_quick_menu_placement,
    logical_rect_to_physical,
};
use crate::ui::components::{c, c_alpha, pointer_on_hover, state_layer_hover, weight};
use desktop_model::prefs::DesktopPrefs;
use desktop_model::tokens::clamp_text_scale;
use desktop_model::tray::{
    MainWindowState, TrayEvent, TrayStore, TrayUpdatePhase, format_endpoint_url,
    tray_gateway_menu_label, tray_update_phase_label,
};

use super::{
    PopoverDismissCallback, PopoverEventCallback, PopupWindowController, popup_border_color,
    popup_surface_alpha, status_dot_color,
};

const MENU_BORDER: f32 = 1.0;
const MENU_PAD: f32 = 6.0;
const MENU_GAP: f32 = 2.0;
const MENU_ITEM_BASE_H: f32 = 32.0;
const MENU_ITEM_COUNT: usize = 5;
const MENU_DIVIDER_PY: f32 = 3.0;
const MENU_DIVIDER_H: f32 = 1.0;
const MENU_CHILD_COUNT: usize = MENU_ITEM_COUNT + 1;

fn quick_menu_item_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (MENU_ITEM_BASE_H * (0.72 + 0.28 * scale)).round()
}

pub fn desired_quick_menu_height(text_scale: f32) -> f32 {
    let item_h = quick_menu_item_height(text_scale);
    let divider_h = MENU_DIVIDER_PY * 2.0 + MENU_DIVIDER_H;
    let gaps = MENU_GAP * (MENU_CHILD_COUNT - 1) as f32;
    (MENU_BORDER * 2.0 + MENU_PAD * 2.0 + item_h * MENU_ITEM_COUNT as f32 + divider_h + gaps)
        .clamp(QUICK_MENU_MIN_HEIGHT, QUICK_MENU_MAX_HEIGHT)
}

pub struct TrayMenuView {
    popup: PopupWindowController,
}

impl std::fmt::Debug for TrayMenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayMenuView")
            .field("dismissed", &self.popup.dismissed)
            .finish_non_exhaustive()
    }
}

struct MenuItemSpec<'a> {
    text: &'a str,
    fg: u32,
    w: u16,
    bg: Option<Color>,
    hover: Color,
    disabled: bool,
    tabular: bool,
}

fn menu_item(
    ui: &mut Ui<'_>,
    height: f32,
    spec: MenuItemSpec<'_>,
    leading: impl FnOnce(&mut Ui<'_>),
    trailing: Option<IconName>,
) -> bool {
    let (_, resp) = ui
        .row()
        .w_fill()
        .h(height)
        .px(9.0)
        .rounded(6.0)
        .when_some(spec.bg, |r, bg| r.bg(bg))
        .when(!spec.disabled, |r| r.hover(|s| s.bg(spec.hover)))
        .when(spec.disabled, |r| r.opacity(0.65))
        .items_center()
        .when(trailing.is_some(), |r| r.justify_between())
        .gap(8.0)
        .show_with_response(|ui| {
            ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                ui.row().w(16.0).center().show(leading);
                ui.text(spec.text)
                    .w_fill()
                    .text_size(12.5)
                    .font_weight(weight(spec.w))
                    .tabular_nums(spec.tabular)
                    .text_color(c(spec.fg))
                    .truncate();
            });
            if let Some(ic) = trailing {
                ui.icon(ic).size(12.0).text_color(c(spec.fg).alpha(0.55));
            }
        });
    if !spec.disabled {
        pointer_on_hover(ui, &resp);
        resp.clicked()
    } else {
        false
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
        }
    }

    pub fn with_anchor(mut self, anchor: TrayAnchor) -> Self {
        self.popup.anchor = Some(anchor);
        self
    }

    pub fn set_prefs(&mut self, prefs: DesktopPrefs) {
        self.popup.prefs = prefs;
    }

    pub fn render_ui(&mut self, ui: &mut Ui<'_>, main_window: MainWindowState) {
        let target_rect = self.popup.anchor.map(|anchor| {
            let placed = compute_quick_menu_placement(
                &anchor,
                desired_quick_menu_height(self.popup.prefs.text_scale),
            );
            logical_rect_to_physical(placed.bounds, anchor.scale_factor)
        });
        if !self.popup.poll_window_lifecycle(ui, target_rect, true) {
            return;
        }

        let snap = self.popup.current_snapshot();
        let p = self.popup.prefs.resolve_palette(ui.theme().is_dark());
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

        let item_h = quick_menu_item_height(self.popup.prefs.text_scale);
        let is_windows = cfg!(target_os = "windows");
        let solid_bg = c_alpha(p.elevated, popup_surface_alpha(&p, true, is_windows));
        let border = popup_border_color(&p, is_windows);
        let (mut window_clicked, mut toggle_gw, mut copy_url, mut update_now, mut quit_all) =
            (false, false, false, false, false);

        ui.column()
            .w_fill()
            .h_fill()
            .rounded(12.0)
            .overflow_hidden()
            .border(MENU_BORDER, border)
            .bg(solid_bg)
            .p(MENU_PAD)
            .gap(MENU_GAP)
            .show(|ui| {
                window_clicked = menu_item(
                    ui,
                    item_h,
                    MenuItemSpec {
                        text: main_window.action_label(),
                        fg: p.text_primary,
                        w: 600,
                        bg: None,
                        hover: primary_hover,
                        disabled: main_window == MainWindowState::Checking,
                        tabular: false,
                    },
                    |ui| {
                        let icon = match main_window {
                            MainWindowState::Open => IconName::Close,
                            MainWindowState::Closed => IconName::Modules,
                            MainWindowState::Checking => IconName::Refresh,
                        };
                        ui.icon(icon).size(14.0).text_color(c(p.accent_text));
                    },
                    (main_window == MainWindowState::Closed).then_some(IconName::ArrowRight),
                );

                toggle_gw = menu_item(
                    ui,
                    item_h,
                    MenuItemSpec {
                        text: &gateway_label,
                        fg: if snap.gateway_busy {
                            p.text_secondary
                        } else {
                            p.text_primary
                        },
                        w: 500,
                        bg: None,
                        hover: hover_bg,
                        disabled: snap.gateway_busy,
                        tabular: true,
                    },
                    |ui| {
                        ui.row().size(7.0, 7.0).rounded_full().bg(c(dot_color));
                    },
                    None,
                );

                copy_url = menu_item(
                    ui,
                    item_h,
                    MenuItemSpec {
                        text: if copied {
                            "已复制服务地址"
                        } else {
                            "复制服务地址"
                        },
                        fg: if copied { p.ok } else { p.text_primary },
                        w: 500,
                        bg: None,
                        hover: hover_bg,
                        disabled: false,
                        tabular: false,
                    },
                    |ui| {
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
                    },
                    None,
                );

                let upd_fg = if update_busy {
                    p.text_secondary
                } else if has_update {
                    p.on_primary_container
                } else {
                    p.text_primary
                };
                let upd_ic = if has_update && !update_busy {
                    p.on_primary_container
                } else if has_update {
                    p.accent_text
                } else {
                    p.text_secondary
                };
                update_now = menu_item(
                    ui,
                    item_h,
                    MenuItemSpec {
                        text: &update_label,
                        fg: upd_fg,
                        w: if has_update { 600 } else { 500 },
                        bg: (has_update && !update_busy).then(|| c(p.primary_container)),
                        hover: if has_update { primary_hover } else { hover_bg },
                        disabled: update_busy,
                        tabular: false,
                    },
                    |ui| {
                        ui.icon(IconName::Refresh).size(13.0).text_color(c(upd_ic));
                    },
                    None,
                );

                ui.row().w_fill().px(9.0).py(MENU_DIVIDER_PY).show(|ui| {
                    ui.row()
                        .w_fill()
                        .h(MENU_DIVIDER_H)
                        .bg(c_alpha(p.hairline, if p.is_dark() { 0.70 } else { 0.85 }));
                });

                quit_all = menu_item(
                    ui,
                    item_h,
                    MenuItemSpec {
                        text: "全部退出（含本地服务）",
                        fg: p.error,
                        w: 500,
                        bg: None,
                        hover: danger_hover,
                        disabled: false,
                        tabular: false,
                    },
                    |ui| {
                        ui.icon(IconName::Close).size(13.0).text_color(c(p.error));
                    },
                    None,
                );
            });

        if window_clicked && let Some(event) = main_window.action_event() {
            self.popup.emit(event);
            if main_window == MainWindowState::Closed {
                self.popup.dismiss(ui);
            }
        } else if toggle_gw {
            self.popup.emit(TrayEvent::ToggleGateway);
        } else if copy_url {
            self.popup
                .copy_endpoint(url, Duration::from_millis(1600), ui);
        } else if update_now {
            self.popup.emit(TrayEvent::UpdateNow);
        } else if quit_all {
            self.popup.emit(TrayEvent::QuitAll);
            self.popup.dismiss(ui);
        }
    }
}
