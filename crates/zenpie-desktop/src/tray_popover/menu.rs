//! `248px` GPUI-rendered Google Material 3 Frosted Quick Menu for tray right-click.

use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::*;

use crate::prefs::DesktopPrefs;
use crate::tokens::{Palette, clamp_text_scale};
use crate::tray::{
    PopupDismissDecision, PopupDismissTracker, QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT,
    TrayAnchor, TrayEvent, TrayStore, TrayUpdatePhase, compute_quick_menu_placement,
    configure_popup_hwnd_with_bounds, format_endpoint_url, hide_popup_window,
    logical_rect_to_physical, sample_popup_focus, tray_gateway_menu_label, tray_update_phase_label,
};
use crate::ui::motion::state_layer_hover;

use super::{
    PopoverDismissCallback, PopoverEventCallback, PopupThemeSig, TABULAR_NUMS,
    apply_popup_frosted_theme, apply_popup_surface_fill, c, clear_popup_root_background,
    popup_border_color, popup_surface_alpha, scaled_rem, status_dot_color, weight, window_is_dark,
};

/// Compute tight, content-fitted height (`220..=340px`) for the `248px` GPUI-rendered frosted
/// right-click quick menu (`252px` at `1.0x`: 4 single-line rows + divider + 2-line quit row +
/// danger quit row + border/padding, leaving zero bottom gap).
pub fn desired_quick_menu_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (252.0 * (0.72 + 0.28 * scale))
        .round()
        .clamp(QUICK_MENU_MIN_HEIGHT, QUICK_MENU_MAX_HEIGHT)
}

/// Sleek `248px` GPUI-rendered Google Material 3 Frosted Quick Menu for tray right-click.
///
/// Replaces native grey OS context menus with a `14px`-rounded, blurred Material 3 popup styled
/// with the user's exact `Palette`, `ThemePreset`, `AccentPreset`, UI font, `text_scale`,
/// `animate_popover_enter`, and `state_layer_hover` pill rows.
pub struct TrayMenuView {
    store: TrayStore,
    prefs: DesktopPrefs,
    anchor: Option<TrayAnchor>,
    keep_warm: bool,
    system_is_dark: bool,
    palette: Palette,
    last_theme_sig: Option<PopupThemeSig>,
    focus_handle: FocusHandle,
    copied_addr: bool,
    copy_reset_task: Option<Task<()>>,
    was_activated: bool,
    configuring_window: bool,
    dismissed: bool,
    popup_hwnd: isize,
    opened_at: Instant,
    dismiss_tracker: PopupDismissTracker,
    open_epoch: u64,
    last_seen_revision: u64,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
    activation_sub: Option<Subscription>,
    appearance_sub: Option<Subscription>,
    _place_task: Option<Task<()>>,
    _sync_watch_task: Option<Task<()>>,
    _focus_watch_task: Option<Task<()>>,
}

impl std::fmt::Debug for TrayMenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayMenuView")
            .field("system_is_dark", &self.system_is_dark)
            .field("open_epoch", &self.open_epoch)
            .finish_non_exhaustive()
    }
}

impl TrayMenuView {
    /// Construct a new frosted right-click quick menu view bound to [`TrayStore`] and [`DesktopPrefs`].
    pub fn new(
        store: TrayStore,
        prefs: DesktopPrefs,
        open_epoch: u64,
        on_event: PopoverEventCallback,
        on_dismiss: PopoverDismissCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let system_is_dark = prefs.theme_preset.is_dark();
        let palette = prefs.resolve_palette(system_is_dark);
        let last_seen_revision = store.revision();

        Self {
            store,
            prefs,
            anchor: None,
            keep_warm: false,
            system_is_dark,
            palette,
            last_theme_sig: None,
            focus_handle: cx.focus_handle(),
            copied_addr: false,
            copy_reset_task: None,
            was_activated: false,
            configuring_window: false,
            dismissed: false,
            popup_hwnd: 0,
            opened_at: Instant::now(),
            dismiss_tracker: PopupDismissTracker::new(),
            open_epoch,
            last_seen_revision,
            on_event,
            on_dismiss,
            activation_sub: None,
            appearance_sub: None,
            _place_task: None,
            _sync_watch_task: None,
            _focus_watch_task: None,
        }
    }

    /// Attach the resolved [`TrayAnchor`] so Windows snaps the borderless menu pixel-accurately
    /// above the taskbar edge, left-aligned with the tray icon.
    pub fn with_anchor(mut self, anchor: TrayAnchor) -> Self {
        self.anchor = Some(anchor);
        self
    }

    /// Keep the quick-menu HWND warm and hidden on dismiss instead of destroying it on Windows.
    pub fn with_keep_warm(mut self, keep_warm: bool) -> Self {
        self.keep_warm = keep_warm;
        self
    }

    fn target_physical_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let anchor = self.anchor?;
        let desired_h = desired_quick_menu_height(self.prefs.text_scale);
        let placed = compute_quick_menu_placement(&anchor, desired_h);
        Some(logical_rect_to_physical(placed.bounds, anchor.scale_factor))
    }

    fn stop_watch_tasks(&mut self) {
        self._place_task = None;
        self._sync_watch_task = None;
        self._focus_watch_task = None;
    }

    /// Run Win32 borderless styling, `SetWindowPos`, and foreground activation on the UI thread
    /// strictly OUTSIDE GPUI's mutable `App` borrow so synchronous `WM_MOVE`/`WM_SIZE` callbacks
    /// never trigger `RefCell already borrowed` errors in `zenpie-desktop.log`.
    fn schedule_window_placement(
        &mut self,
        clear_root_bg: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known_hwnd = self.popup_hwnd;
        let target_rect = self.target_physical_rect();
        let expected_epoch = self.open_epoch;
        self._place_task = Some(cx.spawn_in(window, async move |this, cx| {
            let hwnd = configure_popup_hwnd_with_bounds(known_hwnd, target_rect, true);
            let _ = this.update_in(cx, |this, window, cx| {
                if this.open_epoch != expected_epoch || this.dismissed {
                    return;
                }
                if hwnd != 0 {
                    this.popup_hwnd = hwnd;
                }
                if clear_root_bg {
                    clear_popup_root_background(window, cx);
                }
                this.configuring_window = false;
                window.focus(&this.focus_handle, cx);
                if window.is_window_active() {
                    this.was_activated = true;
                }
            });
        }));
    }

    fn start_watch_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let watch_store = self.store.clone();
        self._sync_watch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let rev = watch_store.revision();
                let keep_going = this
                    .update(cx, |view, cx| {
                        if view.dismissed {
                            return false;
                        }
                        if view.last_seen_revision != rev {
                            view.last_seen_revision = rev;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));

        self._focus_watch_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                let keep_going = this
                    .update_in(cx, |view, window, _cx| {
                        if view.dismissed {
                            return false;
                        }
                        let hwnd = view.popup_hwnd;
                        if hwnd == 0 {
                            return view.opened_at.elapsed() < Duration::from_millis(250);
                        }
                        let Some(sample) = sample_popup_focus(hwnd) else {
                            return false;
                        };
                        match view
                            .dismiss_tracker
                            .evaluate(view.opened_at.elapsed(), sample)
                        {
                            PopupDismissDecision::KeepOpen => true,
                            PopupDismissDecision::DismissForegroundLost
                            | PopupDismissDecision::DismissOutsideClick => {
                                view.dismiss(window);
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    /// Hide a warm quick menu initiated by `TrayCoordinator::close_popup` without destroying it.
    pub fn hide_warm(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed = true;
        self.stop_watch_tasks();
        hide_popup_window(self.popup_hwnd);
        cx.notify();
    }

    /// Re-present an already warm hidden quick-menu HWND at `anchor` in <15ms.
    pub fn present_warm(
        &mut self,
        prefs: DesktopPrefs,
        anchor: TrayAnchor,
        open_epoch: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prefs = prefs;
        self.anchor = Some(anchor);
        self.open_epoch = open_epoch;
        self.dismissed = false;
        self.was_activated = false;
        self.configuring_window = true;
        self.opened_at = Instant::now();
        self.dismiss_tracker = PopupDismissTracker::new();
        self.last_seen_revision = self.store.revision();

        self.system_is_dark = window_is_dark(window);
        self.palette = self.prefs.resolve_palette(self.system_is_dark);
        self.apply_frosted_theme(window, cx);

        window.focus(&self.focus_handle, cx);
        if window.is_window_active() {
            self.was_activated = true;
        }
        self.schedule_window_placement(false, window, cx);
        self.start_watch_tasks(window, cx);
        cx.notify();
    }

    /// Attach window backdrop, theme tokens, exact placement, focus, appearance sync, blur-to-hide,
    /// and Windows outside-click defense-in-depth watcher.
    pub fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opened_at = Instant::now();
        self.configuring_window = true;
        self.system_is_dark = window_is_dark(window);
        self.palette = self.prefs.resolve_palette(self.system_is_dark);
        self.apply_frosted_theme(window, cx);
        self.schedule_window_placement(true, window, cx);
        window.focus(&self.focus_handle, cx);
        #[cfg(target_os = "macos")]
        window.activate_window();
        if window.is_window_active() {
            self.was_activated = true;
        }

        self.activation_sub = Some(cx.observe_window_activation(window, |this, window, _cx| {
            if window.is_window_active() {
                this.was_activated = true;
            } else if this.was_activated && !this.configuring_window && !this.dismissed {
                this.dismiss(window);
            }
        }));

        self.appearance_sub = Some(cx.observe_window_appearance(window, |this, window, cx| {
            let dark = window_is_dark(window);
            if this.system_is_dark != dark {
                this.system_is_dark = dark;
                this.palette = this.prefs.resolve_palette(dark);
                this.last_theme_sig = None;
                this.apply_frosted_theme(window, cx);
                clear_popup_root_background(window, cx);
                cx.notify();
            }
        }));

        self.start_watch_tasks(window, cx);
    }

    fn apply_frosted_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        apply_popup_frosted_theme(
            &self.prefs,
            self.system_is_dark,
            &self.palette,
            &mut self.last_theme_sig,
            window,
            cx,
        );
    }

    fn dismiss(&mut self, window: &mut Window) {
        if self.dismissed {
            return;
        }
        self.dismissed = true;
        self.stop_watch_tasks();
        hide_popup_window(self.popup_hwnd);
        (self.on_dismiss)();
        if !self.keep_warm {
            window.remove_window();
        }
    }

    fn emit(&self, event: TrayEvent) {
        (self.on_event)(event);
    }

    fn icon_slot(child: impl IntoElement) -> Div {
        div()
            .w(px(16.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(child)
    }

    fn copy_endpoint(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.copied_addr = true;
        cx.notify();
        self.copy_reset_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.copied_addr = false;
                cx.notify();
            });
        }));
    }
}

impl Render for TrayMenuView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let snap = self.store.snapshot();
        let ui_font_family = cx.theme().font_family.clone();
        let hover_bg = state_layer_hover(&p, false);
        let primary_hover = state_layer_hover(&p, true);
        let danger_hover = c(p.error).opacity(if p.is_dark() { 0.16 } else { 0.10 });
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

        let surface = apply_popup_surface_fill(
            div()
                .id("zenpie-tray-quick-menu-root")
                .track_focus(&self.focus_handle)
                .size_full()
                .rounded(px(14.))
                .overflow_hidden()
                .border_1()
                .border_color(popup_border_color(&p, is_windows))
                .p(px(6.))
                .font_family(ui_font_family)
                .text_color(c(p.text_primary))
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, _| {
                    if ev.keystroke.key == "escape" {
                        this.dismiss(window);
                    }
                })),
            &p,
            p.elevated,
            frosted_alpha,
            is_windows,
        );

        let panel =
            surface
                .child(
                    div()
                        .id("tray-qmenu-open-main")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(primary_hover))
                        .cursor_pointer()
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
                                .child(Self::icon_slot(
                                    Icon::new(IconName::LayoutDashboard)
                                        .size(px(14.))
                                        .text_color(c(p.accent_text)),
                                ))
                                .child(
                                    div()
                                        .debug_selector(|| "tray-qmenu-label-0".to_string())
                                        .text_size(scaled_rem(13.))
                                        .font_weight(weight(600))
                                        .text_color(c(p.text_primary))
                                        .whitespace_nowrap()
                                        .child("打开 ZenPie 主窗口"),
                                ),
                        )
                        .child(
                            Icon::new(IconName::ArrowRight)
                                .size(px(12.))
                                .text_color(c(p.text_tertiary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::OpenMainWindow(None));
                            this.dismiss(window);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-gateway")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(c(dot_color)),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "tray-qmenu-label-1".to_string())
                                .flex_1()
                                .min_w_0()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(500))
                                .font_features(TABULAR_NUMS.clone())
                                .text_color(c(p.text_primary))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(gateway_label),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(TrayEvent::ToggleGateway);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-copy-addr")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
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
                                .child(Self::icon_slot(
                                    Icon::new(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(px(13.))
                                    .text_color(c(if copied { p.ok } else { p.text_secondary })),
                                ))
                                .child(
                                    div()
                                        .debug_selector(|| "tray-qmenu-label-2".to_string())
                                        .text_size(scaled_rem(12.5))
                                        .font_weight(weight(500))
                                        .text_color(c(if copied { p.ok } else { p.text_primary }))
                                        .whitespace_nowrap()
                                        .child(if copied {
                                            "已复制服务地址"
                                        } else {
                                            "复制服务地址"
                                        }),
                                ),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.copy_endpoint(url.clone(), cx);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-update")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            Icon::new(IconName::RefreshCw).size(px(13.)).text_color(c(
                                if has_update {
                                    p.accent_text
                                } else {
                                    p.text_secondary
                                },
                            )),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "tray-qmenu-label-3".to_string())
                                .flex_1()
                                .min_w_0()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(if has_update { 600 } else { 500 }))
                                .text_color(c(if has_update {
                                    p.accent_text
                                } else {
                                    p.text_primary
                                }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(update_label),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            if !update_busy {
                                this.emit(TrayEvent::UpdateNow);
                            }
                        })),
                )
                .child(
                    div()
                        .h(px(1.))
                        .mx(px(8.))
                        .my(px(4.))
                        .flex_none()
                        .bg(c(p.hairline).opacity(if p.is_dark() { 0.70 } else { 0.85 })),
                )
                .child(
                    div()
                        .id("tray-qmenu-quit-ui")
                        .w_full()
                        .min_h(px(46.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            Icon::new(IconName::EyeOff)
                                .size(px(13.))
                                .text_color(c(p.text_secondary)),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .debug_selector(|| "tray-qmenu-label-4".to_string())
                                        .text_size(scaled_rem(12.5))
                                        .font_weight(weight(500))
                                        .line_height(scaled_rem(17.))
                                        .text_color(c(p.text_primary))
                                        .whitespace_nowrap()
                                        .child("仅退出界面"),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(11.5))
                                        .line_height(scaled_rem(15.))
                                        .text_color(c(p.text_secondary))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child("保持本地服务在后台运行"),
                                ),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitUiOnly);
                            this.dismiss(window);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-quit-all")
                        .debug_selector(|| "tray-qmenu-last-row".to_string())
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(danger_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            Icon::new(IconName::Close)
                                .size(px(13.))
                                .text_color(c(p.error)),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "tray-qmenu-label-5".to_string())
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(500))
                                .text_color(c(p.error))
                                .whitespace_nowrap()
                                .child("全部退出（含本地服务）"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitAll);
                            this.dismiss(window);
                        })),
                );

        div().size_full().child(panel)
    }
}
