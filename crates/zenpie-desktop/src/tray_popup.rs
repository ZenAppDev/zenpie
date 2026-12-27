pub mod geometry;
pub mod popup;

pub use self::geometry::{
    AnchorProbe, POPOVER_EDGE_GAP, POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT,
    POPOVER_SCREEN_MARGIN, POPOVER_WIDTH, PopoverAnchorEdge, PopoverPlacement,
    QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, QUICK_MENU_WIDTH, RectF, TrayAnchor,
    compute_anchored_popup_placement, compute_popover_placement, compute_quick_menu_placement,
    infer_anchor_edge, logical_rect_to_physical, normalize_scale_factor, physical_rect_to_logical,
    point_in_physical_rect, reconcile_tray_icon_rect, register_anchor_probe, resolve_anchor,
};
pub use self::popup::{
    POPUP_OUTSIDE_CLICK_GRACE, POPUP_TOGGLE_DEBOUNCE, PhysicalRect, PopupDismissDecision,
    PopupDismissTracker, PopupFocusSample, PopupFocusWatcher, PopupPlatformHooks, WIN32_WS_BORDER,
    WIN32_WS_CAPTION, WIN32_WS_DLGFRAME, WIN32_WS_EX_NOACTIVATE, WIN32_WS_EX_TOOLWINDOW,
    WIN32_WS_EX_TOPMOST, WIN32_WS_POPUP, WIN32_WS_THICKFRAME, configure_popup_hwnd_with_bounds,
    hide_popup_window, is_popup_ex_style, is_popup_window_class, popup_client_screen_rect,
    register_popup_platform_hooks, sample_popup_focus, strip_popup_frame_style,
    strip_popup_noactivate_ex_style,
};
