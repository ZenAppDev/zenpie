//! `248px` CPUI right-click quick menu for the system tray.
//!
//! Phase 1 (`cpui-tray-preview`) will restore full visual polish from
//! `git show main:crates/zenpie-desktop/src/tray_popover/menu.rs`.

use cpui::{Key, Ui};
use cpui_icons::IconName;

use crate::prefs::DesktopPrefs;
use crate::tokens::clamp_text_scale;
use crate::tray::{
    QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, TrayEvent, TrayStore, format_endpoint_url,
    tray_gateway_menu_label,
};
use crate::ui::components::{c_alpha, hairline_h};

use super::{
    PopoverDismissCallback, PopoverEventCallback, popup_border_color, popup_surface_alpha,
};

/// Compute tight, content-fitted height (`220..=340px`) for the `248px` tray right-click quick
/// menu (`252px` at `1.0x`).
pub fn desired_quick_menu_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (252.0 * (0.72 + 0.28 * scale))
        .round()
        .clamp(QUICK_MENU_MIN_HEIGHT, QUICK_MENU_MAX_HEIGHT)
}

/// Sleek `248px` CPUI right-click quick menu view.
pub struct TrayMenuView {
    store: TrayStore,
    prefs: DesktopPrefs,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
}

impl std::fmt::Debug for TrayMenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayMenuView").finish_non_exhaustive()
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
        Self {
            store,
            prefs,
            on_event,
            on_dismiss,
        }
    }

    /// Update active preferences.
    pub fn set_prefs(&mut self, prefs: DesktopPrefs) {
        self.prefs = prefs;
    }

    /// Render the CPUI right-click quick menu into `ui`.
    pub fn render_ui(&mut self, ui: &mut Ui<'_>) {
        if ui.take_key(Key::Escape) {
            (self.on_dismiss)();
            return;
        }
        let snap = self.store.snapshot();
        let palette = self.prefs.resolve_palette(self.prefs.theme_preset.is_dark());
        let bg = c_alpha(
            palette.canvas,
            popup_surface_alpha(&palette, true, cfg!(target_os = "windows")),
        );
        let border = popup_border_color(&palette, cfg!(target_os = "windows"));
        let gw_label = tray_gateway_menu_label(&snap.summary, snap.gateway_busy);

        ui.column()
            .w_fill()
            .h_fill()
            .bg(bg)
            .border(1.0, border)
            .rounded(14.0)
            .p(8.0)
            .gap(4.0)
            .children(|ui| {
                if ui.button("打开主窗口").icon(IconName::Home).ghost().clicked() {
                    (self.on_event)(TrayEvent::OpenMainWindow(None));
                    (self.on_dismiss)();
                }
                if ui.button(gw_label).icon(IconName::Power).ghost().clicked() {
                    (self.on_event)(TrayEvent::ToggleGateway);
                    (self.on_dismiss)();
                }
                if ui
                    .button("复制推理入口地址")
                    .icon(IconName::Copy)
                    .ghost()
                    .clicked()
                {
                    ui.copy_text(format_endpoint_url(&snap.summary.gateway_addr));
                    (self.on_dismiss)();
                }
                if ui
                    .button("检查更新")
                    .icon(IconName::Refresh)
                    .ghost()
                    .clicked()
                {
                    (self.on_event)(TrayEvent::CheckUpdates);
                    (self.on_dismiss)();
                }
                hairline_h(ui, &palette);
                if ui
                    .button("退出界面（后台继续运行）")
                    .icon(IconName::LogOut)
                    .ghost()
                    .clicked()
                {
                    (self.on_event)(TrayEvent::QuitUiOnly);
                    (self.on_dismiss)();
                }
                if ui
                    .button("完全退出")
                    .icon(IconName::Close)
                    .danger()
                    .clicked()
                {
                    (self.on_event)(TrayEvent::QuitAll);
                    (self.on_dismiss)();
                }
            });
    }
}
