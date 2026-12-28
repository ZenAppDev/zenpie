mod geometry;
mod popup;

#[cfg(target_os = "macos")]
pub use self::geometry::normalize_scale_factor;
pub use self::geometry::{
    POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT, POPOVER_WIDTH, PopoverAnchorEdge,
    QUICK_MENU_WIDTH, RectF, TrayAnchor, compute_popover_placement, infer_anchor_edge,
    register_anchor_probe, resolve_anchor,
};
#[cfg(windows)]
pub use self::geometry::{
    QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, compute_quick_menu_placement,
    logical_rect_to_physical, physical_rect_to_logical, reconcile_tray_icon_rect,
};
pub use self::popup::{POPUP_OUTSIDE_CLICK_GRACE, POPUP_TOGGLE_DEBOUNCE};
#[cfg(windows)]
pub use self::popup::{
    PopupDismissDecision, PopupDismissTracker, PopupFocusSample, PopupFocusWatcher,
    PopupPlatformHooks, configure_popup_hwnd_with_bounds, hide_popup_window, is_popup_ex_style,
    is_popup_window_class, popup_client_screen_rect, register_popup_platform_hooks,
    sample_popup_focus, strip_popup_frame_style, strip_popup_noactivate_ex_style,
};
