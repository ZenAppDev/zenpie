//! Borderless Win32 popup style helpers, outside-click / foreground-loss dismissal tracker,
//! and platform popup window hook registry.

use std::sync::RwLock;
use std::time::Duration;

use super::geometry::point_in_physical_rect;

/// Win32 `WS_POPUP` window style flag (borderless popup without non-client frame/shadow).
pub const WIN32_WS_POPUP: u32 = 0x8000_0000;
/// Win32 `WS_CAPTION` (`WS_BORDER | WS_DLGFRAME`) window style mask.
pub const WIN32_WS_CAPTION: u32 = 0x00C0_0000;
/// Win32 `WS_BORDER` window style flag.
pub const WIN32_WS_BORDER: u32 = 0x0080_0000;
/// Win32 `WS_DLGFRAME` window style flag.
pub const WIN32_WS_DLGFRAME: u32 = 0x0040_0000;
/// Win32 `WS_THICKFRAME` sizing border window style flag.
pub const WIN32_WS_THICKFRAME: u32 = 0x0004_0000;
/// Win32 `WS_EX_TOOLWINDOW` extended style flag set by GPUI for `WindowKind::PopUp`.
pub const WIN32_WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
/// Win32 `WS_EX_TOPMOST` extended style flag set by GPUI for `WindowKind::PopUp`.
pub const WIN32_WS_EX_TOPMOST: u32 = 0x0000_0008;
/// Win32 `WS_EX_NOACTIVATE` extended style flag that would prevent a popup from taking focus.
pub const WIN32_WS_EX_NOACTIVATE: u32 = 0x0800_0000;

/// Convert a GPUI Windows `WindowKind::PopUp` style (`WS_OVERLAPPED` promoted by Win32 to
/// `WS_CAPTION`) into a true borderless `WS_POPUP` style while preserving visibility and
/// sibling-clipping bits.
///
/// Stripping `WS_CAPTION | WS_BORDER | WS_DLGFRAME | WS_THICKFRAME` prevents Windows DWM from
/// attaching an 8px/square non-client frame and shadow around the DirectComposition swapchain
/// behind GPUI's `16px`/`14px` rounded tray cards.
pub const fn strip_popup_frame_style(style: u32) -> u32 {
    (style & !(WIN32_WS_CAPTION | WIN32_WS_BORDER | WIN32_WS_DLGFRAME | WIN32_WS_THICKFRAME))
        | WIN32_WS_POPUP
}

/// Ensure `WS_EX_NOACTIVATE` is cleared on a tray popup HWND so Windows delivers real
/// foreground activation (`WM_ACTIVATE`) and blur-to-dismiss deactivation events.
pub const fn strip_popup_noactivate_ex_style(ex_style: u32) -> u32 {
    ex_style & !WIN32_WS_EX_NOACTIVATE
}

/// Returns `true` when an HWND's `GWL_EXSTYLE` matches GPUI's `WindowKind::PopUp` signature
/// (`WS_EX_TOOLWINDOW | WS_EX_TOPMOST`), distinguishing tray popups from the main window.
pub const fn is_gpui_popup_ex_style(ex_style: u32) -> bool {
    let required = WIN32_WS_EX_TOOLWINDOW | WIN32_WS_EX_TOPMOST;
    (ex_style & required) == required
}

/// Returns `true` when a Win32 window class name belongs to GPUI (`gpui-pre` or `gpui-fast`).
pub fn is_gpui_window_class(class_name: &str) -> bool {
    matches!(class_name, "Zed::Window" | "GpuiFast::Window")
}

/// Validate a screen-space client rect `(x, y, width, height)` for preserving exact popup
/// placement when switching from `WS_CAPTION` (non-zero NC border) to borderless `WS_POPUP`.
pub const fn popup_client_screen_rect(
    client_origin: (i32, i32),
    client_size: (i32, i32),
) -> Option<(i32, i32, i32, i32)> {
    if client_size.0 > 0 && client_size.1 > 0 {
        Some((
            client_origin.0,
            client_origin.1,
            client_size.0,
            client_size.1,
        ))
    } else {
        None
    }
}

/// Grace period after opening a tray popup before outside-click / foreground-loss polling arms.
///
/// Prevents transient focus churn during window creation or the opening tray icon mouse click
/// from dismissing the popup on its first frames.
pub const POPUP_OUTSIDE_CLICK_GRACE: Duration = Duration::from_millis(140);

/// Debounce window after a blur or outside-click dismissal so clicking the tray icon while its
/// popup is open toggles it closed cleanly instead of immediately reopening it.
pub const POPUP_TOGGLE_DEBOUNCE: Duration = Duration::from_millis(320);

/// Point-in-time snapshot of OS foreground and mouse state sampled while a tray popup is visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PopupFocusSample {
    /// Current OS foreground HWND (`0` when none).
    pub foreground_hwnd: isize,
    /// This tray popup's own HWND (`0` when unknown).
    pub popup_hwnd: isize,
    /// Popup's current physical screen rect `(x, y, width, height)`.
    pub popup_rect: Option<(i32, i32, i32, i32)>,
    /// Current global cursor position in physical screen coordinates.
    pub cursor_pos: Option<(i32, i32)>,
    /// Whether any primary, secondary, or middle mouse button is currently held down globally.
    pub any_mouse_down: bool,
}

/// Dismissal decision produced by [`PopupDismissTracker::evaluate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupDismissDecision {
    /// Keep the popup open.
    KeepOpen,
    /// Dismiss because another window took foreground focus.
    DismissForegroundLost,
    /// Dismiss because a fresh mouse press occurred outside the popup's screen rectangle.
    DismissOutsideClick,
}

/// Pure, deterministic state machine backing Windows outside-click and foreground-loss dismissal
/// as defense-in-depth alongside GPUI's `observe_window_activation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PopupDismissTracker {
    initialized: bool,
    ever_foreground: bool,
    initial_foreground_hwnd: isize,
    prev_mouse_down: bool,
    saw_mouse_released: bool,
}

impl PopupDismissTracker {
    /// Construct a fresh tracker when a tray popup opens.
    pub const fn new() -> Self {
        Self {
            initialized: false,
            ever_foreground: false,
            initial_foreground_hwnd: 0,
            prev_mouse_down: false,
            saw_mouse_released: false,
        }
    }

    /// Returns `true` if this popup was ever observed as the OS foreground window.
    pub const fn ever_foreground(&self) -> bool {
        self.ever_foreground
    }

    /// Evaluate the latest OS foreground & mouse sample at `elapsed` since popup open.
    pub fn evaluate(
        &mut self,
        elapsed: Duration,
        sample: PopupFocusSample,
    ) -> PopupDismissDecision {
        if !self.initialized {
            self.initialized = true;
            self.prev_mouse_down = sample.any_mouse_down;
            self.saw_mouse_released = !sample.any_mouse_down;
            if sample.popup_hwnd != 0 && sample.foreground_hwnd == sample.popup_hwnd {
                self.ever_foreground = true;
                self.initial_foreground_hwnd = sample.popup_hwnd;
            } else {
                self.initial_foreground_hwnd = sample.foreground_hwnd;
            }
            return PopupDismissDecision::KeepOpen;
        }

        let fresh_mouse_down =
            sample.any_mouse_down && !self.prev_mouse_down && self.saw_mouse_released;
        if !sample.any_mouse_down {
            self.saw_mouse_released = true;
        }
        self.prev_mouse_down = sample.any_mouse_down;

        if sample.popup_hwnd != 0 && sample.foreground_hwnd == sample.popup_hwnd {
            self.ever_foreground = true;
        }

        if elapsed < POPUP_OUTSIDE_CLICK_GRACE {
            return PopupDismissDecision::KeepOpen;
        }

        if self.ever_foreground
            && sample.popup_hwnd != 0
            && sample.foreground_hwnd != sample.popup_hwnd
        {
            return PopupDismissDecision::DismissForegroundLost;
        }

        if !self.ever_foreground
            && sample.foreground_hwnd != 0
            && sample.foreground_hwnd != self.initial_foreground_hwnd
            && sample.foreground_hwnd != sample.popup_hwnd
        {
            return PopupDismissDecision::DismissForegroundLost;
        }

        if fresh_mouse_down
            && let (Some(cursor), Some(rect)) = (sample.cursor_pos, sample.popup_rect)
            && !point_in_physical_rect(cursor, rect)
        {
            return PopupDismissDecision::DismissOutsideClick;
        }

        PopupDismissDecision::KeepOpen
    }
}

/// Physical screen-space rectangle `(x, y, width, height)` in device pixels.
pub type PhysicalRect = (i32, i32, i32, i32);

/// Platform tray popup window configurator hook registered by `main.rs` on Windows.
pub type PopupWindowConfigurator = fn();

/// Platform hooks for Windows borderless tray popup styling, exact physical positioning,
/// foreground activation, synchronous hide on dismiss, and focus/outside-click sampling.
#[derive(Debug, Clone, Copy)]
pub struct PopupPlatformHooks {
    /// Strip `WS_CAPTION` / `WS_EX_NOACTIVATE` (once) on `known_hwnd` (or the visible GPUI popup
    /// HWND when `known_hwnd == 0`), optionally snap it to exact physical bounds `(x, y, w, h)`,
    /// and optionally show/activate it into the OS foreground. Returns the configured HWND (`0` if
    /// none found).
    pub configure_and_place: fn(isize, Option<PhysicalRect>, bool) -> isize,
    /// Synchronously hide a popup HWND (`ShowWindow(hwnd, SW_HIDE)`) without destroying it,
    /// keeping D3D11 renderer, shaders, DirectComposition visual, and glyph atlas warm.
    pub hide_hwnd: fn(isize),
    /// Sample OS foreground window, popup screen rect, global cursor, and mouse button state.
    pub sample_focus: fn(isize) -> PopupFocusSample,
}

static POPUP_WINDOW_CONFIGURATOR: RwLock<Option<PopupWindowConfigurator>> = RwLock::new(None);
static POPUP_PLATFORM_HOOKS: RwLock<Option<PopupPlatformHooks>> = RwLock::new(None);

fn current_popup_hooks() -> Option<PopupPlatformHooks> {
    POPUP_PLATFORM_HOOKS.read().ok().and_then(|g| *g)
}

/// Register the platform tray popup window style configurator (called once at startup in `main.rs`).
pub fn register_popup_window_configurator(configurator: PopupWindowConfigurator) {
    if let Ok(mut guard) = POPUP_WINDOW_CONFIGURATOR.write() {
        *guard = Some(configurator);
    }
}

/// Register the full Windows tray popup platform hooks (called once at startup in `main.rs`).
pub fn register_popup_platform_hooks(hooks: PopupPlatformHooks) {
    if let Ok(mut guard) = POPUP_PLATFORM_HOOKS.write() {
        *guard = Some(hooks);
    }
}

/// Apply the registered platform popup window style hook, if any (no-op on macOS/Linux/tests).
pub fn configure_popup_window() {
    let _ = configure_popup_hwnd_with_bounds(0, None, false);
}

/// Configure and place `known_hwnd` (or discover the active visible popup HWND when `0`), snap it
/// to `target_physical_rect` if provided, and optionally show/activate it into the OS foreground.
/// Returns the popup HWND (`0` on non-Windows).
pub fn configure_popup_hwnd_with_bounds(
    known_hwnd: isize,
    target_physical_rect: Option<(i32, i32, i32, i32)>,
    activate: bool,
) -> isize {
    if let Some(hooks) = current_popup_hooks() {
        return (hooks.configure_and_place)(known_hwnd, target_physical_rect, activate);
    }
    if let Ok(guard) = POPUP_WINDOW_CONFIGURATOR.read()
        && let Some(configurator) = *guard
    {
        configurator();
    }
    0
}

/// Configure the active tray popup HWND, snap it to `target_physical_rect` if provided, and
/// optionally activate it into the OS foreground. Returns the popup HWND (`0` on non-Windows).
pub fn configure_popup_window_with_bounds(
    target_physical_rect: Option<(i32, i32, i32, i32)>,
    activate: bool,
) -> isize {
    configure_popup_hwnd_with_bounds(0, target_physical_rect, activate)
}

/// Synchronously hide a closing popup HWND via the registered platform hook (no-op on non-Windows).
pub fn hide_popup_window(popup_hwnd: isize) {
    if popup_hwnd == 0 {
        return;
    }
    if let Some(hooks) = current_popup_hooks() {
        (hooks.hide_hwnd)(popup_hwnd);
    }
}

/// Sample OS foreground and outside-click state for `popup_hwnd` (`None` on non-Windows / tests).
pub fn sample_popup_focus(popup_hwnd: isize) -> Option<PopupFocusSample> {
    if popup_hwnd == 0 {
        return None;
    }
    current_popup_hooks().map(|hooks| (hooks.sample_focus)(popup_hwnd))
}
