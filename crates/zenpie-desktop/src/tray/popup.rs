//! Borderless Win32 popup style helpers, outside-click / foreground-loss dismissal tracker,
//! and platform popup window hook registry.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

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
/// Win32 `WS_EX_TOOLWINDOW` extended style flag set for borderless tray popups.
pub const WIN32_WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
/// Win32 `WS_EX_TOPMOST` extended style flag set for borderless tray popups.
pub const WIN32_WS_EX_TOPMOST: u32 = 0x0000_0008;
/// Win32 `WS_EX_NOACTIVATE` extended style flag that would prevent a popup from taking focus.
pub const WIN32_WS_EX_NOACTIVATE: u32 = 0x0800_0000;

/// Convert a Windows tray popup style (`WS_OVERLAPPED` promoted by Win32 to `WS_CAPTION`) into
/// a true borderless `WS_POPUP` style while preserving visibility and sibling-clipping bits.
///
/// Stripping `WS_CAPTION | WS_BORDER | WS_DLGFRAME | WS_THICKFRAME` prevents Windows DWM from
/// attaching an 8px/square non-client frame and shadow behind the `16px`/`14px` rounded tray cards.
pub const fn strip_popup_frame_style(style: u32) -> u32 {
    (style & !(WIN32_WS_CAPTION | WIN32_WS_BORDER | WIN32_WS_DLGFRAME | WIN32_WS_THICKFRAME))
        | WIN32_WS_POPUP
}

/// Ensure `WS_EX_NOACTIVATE` is cleared on a tray popup HWND so Windows delivers real
/// foreground activation (`WM_ACTIVATE`) and blur-to-dismiss deactivation events.
pub const fn strip_popup_noactivate_ex_style(ex_style: u32) -> u32 {
    ex_style & !WIN32_WS_EX_NOACTIVATE
}

/// Returns `true` when an HWND's `GWL_EXSTYLE` matches a tray popup window signature
/// (`WS_EX_TOOLWINDOW | WS_EX_TOPMOST`), distinguishing tray popups from the main window.
pub const fn is_popup_ex_style(ex_style: u32) -> bool {
    let required = WIN32_WS_EX_TOOLWINDOW | WIN32_WS_EX_TOPMOST;
    (ex_style & required) == required
}

/// Returns `true` when a Win32 window class name belongs to CPUI/winit popup windows.
pub fn is_popup_window_class(class_name: &str) -> bool {
    class_name == "Window Class" || class_name.starts_with("winit")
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
/// as defense-in-depth alongside window activation events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PopupDismissTracker {
    initialized: bool,
    ever_foreground: bool,
    prev_mouse_down: bool,
    saw_mouse_released: bool,
}

impl PopupDismissTracker {
    /// Construct a fresh tracker when a tray popup opens.
    pub const fn new() -> Self {
        Self {
            initialized: false,
            ever_foreground: false,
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

        // Unconditional focus-loss dismissal: once the opening grace period passes, any time the
        // popup is not the OS foreground window (even if Windows foreground lock initially blocked
        // activation), it has lost focus and must close immediately.
        if sample.popup_hwnd != 0 && sample.foreground_hwnd != sample.popup_hwnd {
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

/// Polling interval used by [`PopupFocusWatcher`] while a tray popup is visible on Windows.
const POPUP_FOCUS_WATCH_INTERVAL: Duration = Duration::from_millis(35);

/// Lightweight background focus watcher active only while a tray popup HWND is open.
///
/// Samples OS foreground and mouse state without triggering any CPUI repaints while focused,
/// and immediately hides the popup HWND and invokes `on_dismiss` as soon as focus is lost or
/// an outside click occurs (even when the cursor never enters the popup).
#[derive(Debug)]
pub struct PopupFocusWatcher {
    stop: Arc<AtomicBool>,
}

impl PopupFocusWatcher {
    /// Start watching `popup_hwnd` if platform focus hooks are registered; returns `None` on
    /// platforms/tests without native focus hooks.
    pub fn start(
        popup_hwnd: isize,
        opened_at: Instant,
        on_dismiss: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Self> {
        if popup_hwnd == 0 {
            return None;
        }
        let hooks = current_popup_hooks()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let spawned = std::thread::Builder::new()
            .name("zenpie-popup-focus".into())
            .spawn(move || {
                let mut tracker = PopupDismissTracker::new();
                while !stop_bg.load(Ordering::Relaxed) {
                    let sample = (hooks.sample_focus)(popup_hwnd);
                    match tracker.evaluate(opened_at.elapsed(), sample) {
                        PopupDismissDecision::KeepOpen => {}
                        PopupDismissDecision::DismissForegroundLost
                        | PopupDismissDecision::DismissOutsideClick => {
                            if !stop_bg.swap(true, Ordering::Relaxed) {
                                (hooks.hide_hwnd)(popup_hwnd);
                                on_dismiss();
                            }
                            break;
                        }
                    }
                    std::thread::sleep(POPUP_FOCUS_WATCH_INTERVAL);
                }
            });
        spawned.ok().map(|_| Self { stop })
    }

    /// Stop the watcher promptly (idempotent).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for PopupFocusWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Physical screen-space rectangle `(x, y, width, height)` in device pixels.
pub type PhysicalRect = (i32, i32, i32, i32);

/// Platform hooks for Windows borderless tray popup styling, exact physical positioning,
/// foreground activation, synchronous hide on dismiss, and focus/outside-click sampling.
#[derive(Debug, Clone, Copy)]
pub struct PopupPlatformHooks {
    /// Strip `WS_CAPTION` / `WS_EX_NOACTIVATE` (once) on `known_hwnd` (or the visible tray popup
    /// HWND when `known_hwnd == 0`), optionally snap it to exact physical bounds `(x, y, w, h)`,
    /// and optionally show/activate it into the OS foreground. Returns the configured HWND (`0` if
    /// none found).
    pub configure_and_place: fn(isize, Option<PhysicalRect>, bool) -> isize,
    /// Synchronously hide a popup HWND (`ShowWindow(hwnd, SW_HIDE)`) without destroying it,
    /// keeping the surface and glyph cache warm across rapid tray clicks.
    pub hide_hwnd: fn(isize),
    /// Sample OS foreground window, popup screen rect, global cursor, and mouse button state.
    pub sample_focus: fn(isize) -> PopupFocusSample,
}

static POPUP_PLATFORM_HOOKS: RwLock<Option<PopupPlatformHooks>> = RwLock::new(None);

fn current_popup_hooks() -> Option<PopupPlatformHooks> {
    POPUP_PLATFORM_HOOKS.read().ok().and_then(|g| *g)
}

/// Register the full Windows tray popup platform hooks (called once at startup in `gui/win_tray_anchor.rs`).
pub fn register_popup_platform_hooks(hooks: PopupPlatformHooks) {
    if let Ok(mut guard) = POPUP_PLATFORM_HOOKS.write() {
        *guard = Some(hooks);
    }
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
    0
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
