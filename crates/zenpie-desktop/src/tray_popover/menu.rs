//! `248px` CPUI Material Design 3 Frosted Quick Menu for system tray right-click.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::{Key, Ui};
use cpui_icons::IconName;

use crate::prefs::DesktopPrefs;
use crate::tokens::{WindowBackdrop, clamp_text_scale};
use crate::tray::{
    POPUP_OUTSIDE_CLICK_GRACE, PopupDismissDecision, PopupDismissTracker, PopupFocusWatcher,
    QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, TrayAnchor, TrayEvent, TraySnapshot, TrayStore,
    TrayUpdatePhase, compute_quick_menu_placement, configure_popup_hwnd_with_bounds,
    format_endpoint_url, hide_popup_window, logical_rect_to_physical, sample_popup_focus,
    tray_gateway_menu_label, tray_update_phase_label,
};
use crate::ui::apply_window_backdrop;
use crate::ui::components::{c, c_alpha, pointer_on_hover, state_layer_hover, weight};

use super::{
    PopoverDismissCallback, PopoverEventCallback, extract_win32_hwnd, popover_backdrop,
    popup_border_color, popup_gradient, popup_surface_alpha, status_dot_color,
};

/// Compute tight, content-fitted height (`220..=340px`) for the `248px` CPUI right-click quick
/// menu (`252px` at `1.0x`: 4 single-line rows + divider + 2-line quit row + danger quit row
/// + border/padding, leaving zero bottom gap).
pub fn desired_quick_menu_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (252.0 * (0.72 + 0.28 * scale))
        .round()
        .clamp(QUICK_MENU_MIN_HEIGHT, QUICK_MENU_MAX_HEIGHT)
}

/// Sleek `248px` CPUI frosted right-click quick menu view.
pub struct TrayMenuView {
    store: TrayStore,
    cached_rev: u64,
    cached_snap: Arc<TraySnapshot>,
    prefs: DesktopPrefs,
    anchor: Option<TrayAnchor>,
    copied_addr: bool,
    copied_until: Option<Instant>,
    was_focused: bool,
    window_placed: bool,
    dismissed: bool,
    popup_hwnd: isize,
    opened_at: Instant,
    dismiss_tracker: PopupDismissTracker,
    focus_watcher: Option<PopupFocusWatcher>,
    applied_backdrop: Option<(WindowBackdrop, bool)>,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
    #[cfg(test)]
    pub(super) rendered_labels: Vec<String>,
}

impl std::fmt::Debug for TrayMenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayMenuView")
            .field("dismissed", &self.dismissed)
            .finish_non_exhaustive()
    }
}

impl TrayMenuView {
    /// Construct a new CPUI right-click quick menu bound to [`TrayStore`] and [`DesktopPrefs`].
    pub fn new(
        store: TrayStore,
        prefs: DesktopPrefs,
        on_event: PopoverEventCallback,
        on_dismiss: PopoverDismissCallback,
    ) -> Self {
        let cached_rev = store.revision();
        let cached_snap = Arc::new(store.snapshot());
        Self {
            store,
            cached_rev,
            cached_snap,
            prefs,
            anchor: None,
            copied_addr: false,
            copied_until: None,
            was_focused: false,
            window_placed: false,
            dismissed: false,
            popup_hwnd: 0,
            opened_at: Instant::now(),
            dismiss_tracker: PopupDismissTracker::new(),
            focus_watcher: None,
            applied_backdrop: None,
            on_event,
            on_dismiss,
            #[cfg(test)]
            rendered_labels: Vec::new(),
        }
    }

    /// Attach the resolved [`TrayAnchor`] so Windows snaps the borderless menu accurately
    /// above the taskbar edge, left-aligned with the tray icon.
    pub fn with_anchor(mut self, anchor: TrayAnchor) -> Self {
        self.anchor = Some(anchor);
        self
    }

    /// Update active preferences.
    pub fn set_prefs(&mut self, prefs: DesktopPrefs) {
        self.prefs = prefs;
    }

    fn target_physical_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let anchor = self.anchor?;
        let desired_h = desired_quick_menu_height(self.prefs.text_scale);
        let placed = compute_quick_menu_placement(&anchor, desired_h);
        Some(logical_rect_to_physical(placed.bounds, anchor.scale_factor))
    }

    fn emit(&self, event: TrayEvent) {
        (self.on_event)(event);
    }

    fn dismiss(&mut self, ui: &mut Ui<'_>) {
        if self.dismissed {
            return;
        }
        self.dismissed = true;
        self.focus_watcher = None;
        hide_popup_window(self.popup_hwnd);
        (self.on_dismiss)();
        ui.close_window();
    }

    fn copy_endpoint(&mut self, url: String, ui: &mut Ui<'_>) {
        ui.copy_text(url);
        self.copied_addr = true;
        let deadline = Instant::now() + Duration::from_millis(1600);
        self.copied_until = Some(deadline);
        ui.request_repaint_after(Duration::from_millis(1600));
    }

    fn icon_slot(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
        ui.row().w(16.0).center().children(f);
    }

    fn poll_window_lifecycle(&mut self, ui: &mut Ui<'_>) -> bool {
        if self.dismissed {
            return false;
        }

        if let Some(until) = self.copied_until {
            let now = Instant::now();
            if now >= until {
                self.copied_addr = false;
                self.copied_until = None;
            } else {
                ui.request_repaint_after(until.saturating_duration_since(now));
            }
        }

        if self.popup_hwnd == 0 {
            self.popup_hwnd = extract_win32_hwnd(ui);
        }
        if !self.window_placed {
            self.window_placed = true;
            if self.popup_hwnd != 0 {
                let hwnd = configure_popup_hwnd_with_bounds(
                    self.popup_hwnd,
                    self.target_physical_rect(),
                    true,
                );
                if hwnd != 0 {
                    self.popup_hwnd = hwnd;
                }
                if self.focus_watcher.is_none() {
                    self.focus_watcher = PopupFocusWatcher::start(
                        self.popup_hwnd,
                        self.opened_at,
                        Arc::clone(&self.on_dismiss),
                    );
                }
            }
        }

        if ui.take_key(Key::Escape) {
            self.dismiss(ui);
            return false;
        }

        if ui.window_focused() {
            self.was_focused = true;
        } else if self.was_focused && self.opened_at.elapsed() >= POPUP_OUTSIDE_CLICK_GRACE {
            self.dismiss(ui);
            return false;
        }

        if self.popup_hwnd != 0
            && let Some(sample) = sample_popup_focus(self.popup_hwnd)
        {
            match self
                .dismiss_tracker
                .evaluate(self.opened_at.elapsed(), sample)
            {
                PopupDismissDecision::KeepOpen => {
                    if self.focus_watcher.is_none() {
                        ui.request_repaint_after(Duration::from_millis(60));
                    }
                }
                PopupDismissDecision::DismissForegroundLost
                | PopupDismissDecision::DismissOutsideClick => {
                    self.dismiss(ui);
                    return false;
                }
            }
        }

        true
    }

    fn current_snapshot(&mut self) -> Arc<TraySnapshot> {
        let rev = self.store.revision();
        if rev != self.cached_rev {
            self.cached_snap = Arc::new(self.store.snapshot());
            self.cached_rev = rev;
        }
        Arc::clone(&self.cached_snap)
    }

    /// Render the CPUI right-click quick menu into `ui`.
    pub fn render_ui(&mut self, ui: &mut Ui<'_>) {
        if !self.poll_window_lifecycle(ui) {
            return;
        }

        let snap = self.current_snapshot();
        let system_is_dark = ui.theme().is_dark();
        let p = self.prefs.resolve_palette(system_is_dark);
        let desired_backdrop = (popover_backdrop(&p), p.is_dark());
        if self.applied_backdrop != Some(desired_backdrop) {
            apply_window_backdrop(ui, desired_backdrop.0, desired_backdrop.1);
            self.applied_backdrop = Some(desired_backdrop);
        }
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
        let copied = self.copied_addr;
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
            .children(|ui| {
                // Row 0: Open main window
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
                    .children_with_response(|ui| {
                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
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

                // Row 1: Gateway status / toggle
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
                    .children_with_response(|ui| {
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

                // Row 2: Copy endpoint URL
                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .hover(|s| s.bg(hover_bg))
                    .items_center()
                    .gap(8.0)
                    .children_with_response(|ui| {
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

                // Row 3: Check & update
                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .when(!update_busy, |r| r.hover(|s| s.bg(hover_bg)))
                    .when(update_busy, |r| r.opacity(0.65))
                    .items_center()
                    .gap(8.0)
                    .children_with_response(|ui| {
                        Self::icon_slot(ui, |ui| {
                            ui.icon(IconName::Refresh)
                                .size(13.0)
                                .text_color(c(if has_update {
                                    p.accent_text
                                } else {
                                    p.text_secondary
                                }));
                        });
                        ui.text(&update_label)
                            .w_fill()
                            .text_size(12.5)
                            .font_weight(weight(if has_update { 600 } else { 500 }))
                            .text_color(c(if update_busy {
                                p.text_secondary
                            } else if has_update {
                                p.accent_text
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

                // Hairline divider
                ui.row().w_fill().px(8.0).py(4.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .h(1.0)
                        .bg(c_alpha(p.hairline, if p.is_dark() { 0.70 } else { 0.85 }));
                });

                // Row 4: Quit UI only (keep local service running)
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
                    .children_with_response(|ui| {
                        Self::icon_slot(ui, |ui| {
                            ui.icon(IconName::EyeOff)
                                .size(13.0)
                                .text_color(c(p.text_secondary));
                        });
                        ui.column().w_fill().gap(2.0).children(|ui| {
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

                // Row 5: Quit everything (danger)
                let (_, resp) = ui
                    .row()
                    .w_fill()
                    .h(34.0)
                    .px(10.0)
                    .rounded(10.0)
                    .hover(|s| s.bg(danger_hover))
                    .items_center()
                    .gap(8.0)
                    .children_with_response(|ui| {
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
