use std::time::Duration;

pub const POPUP_OUTSIDE_CLICK_GRACE: Duration = Duration::from_millis(140);

pub const POPUP_TOGGLE_DEBOUNCE: Duration = Duration::from_millis(320);

#[cfg(windows)]
mod win32 {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, RwLock};
    use std::time::{Duration, Instant};

    use super::POPUP_OUTSIDE_CLICK_GRACE;
    use crate::tray_popup::geometry::point_in_physical_rect;

    pub const WIN32_WS_POPUP: u32 = 0x8000_0000;
    pub const WIN32_WS_CAPTION: u32 = 0x00C0_0000;
    pub const WIN32_WS_BORDER: u32 = 0x0080_0000;
    pub const WIN32_WS_DLGFRAME: u32 = 0x0040_0000;
    pub const WIN32_WS_THICKFRAME: u32 = 0x0004_0000;
    pub const WIN32_WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    pub const WIN32_WS_EX_TOPMOST: u32 = 0x0000_0008;
    pub const WIN32_WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    pub const fn strip_popup_frame_style(style: u32) -> u32 {
        (style & !(WIN32_WS_CAPTION | WIN32_WS_BORDER | WIN32_WS_DLGFRAME | WIN32_WS_THICKFRAME))
            | WIN32_WS_POPUP
    }

    pub const fn strip_popup_noactivate_ex_style(ex_style: u32) -> u32 {
        ex_style & !WIN32_WS_EX_NOACTIVATE
    }

    pub const fn is_popup_ex_style(ex_style: u32) -> bool {
        let required = WIN32_WS_EX_TOOLWINDOW | WIN32_WS_EX_TOPMOST;
        (ex_style & required) == required
    }

    pub fn is_popup_window_class(class_name: &str) -> bool {
        class_name == "Window Class" || class_name.starts_with("winit")
    }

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

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct PopupFocusSample {
        pub foreground_hwnd: isize,
        pub popup_hwnd: isize,
        pub popup_rect: Option<(i32, i32, i32, i32)>,
        pub cursor_pos: Option<(i32, i32)>,
        pub any_mouse_down: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PopupDismissDecision {
        KeepOpen,
        DismissForegroundLost,
        DismissOutsideClick,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct PopupDismissTracker {
        initialized: bool,
        prev_mouse_down: bool,
        saw_mouse_released: bool,
    }

    impl PopupDismissTracker {
        pub const fn new() -> Self {
            Self {
                initialized: false,
                prev_mouse_down: false,
                saw_mouse_released: false,
            }
        }

        pub fn evaluate(
            &mut self,
            elapsed: Duration,
            sample: PopupFocusSample,
        ) -> PopupDismissDecision {
            if !self.initialized {
                self.initialized = true;
                self.prev_mouse_down = sample.any_mouse_down;
                self.saw_mouse_released = !sample.any_mouse_down;
                return PopupDismissDecision::KeepOpen;
            }

            let fresh_mouse_down =
                sample.any_mouse_down && !self.prev_mouse_down && self.saw_mouse_released;
            if !sample.any_mouse_down {
                self.saw_mouse_released = true;
            }
            self.prev_mouse_down = sample.any_mouse_down;

            if elapsed < POPUP_OUTSIDE_CLICK_GRACE {
                return PopupDismissDecision::KeepOpen;
            }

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

    const POPUP_FOCUS_WATCH_INTERVAL: Duration = Duration::from_millis(35);

    #[derive(Debug)]
    pub struct PopupFocusWatcher {
        stop: Arc<AtomicBool>,
    }

    impl PopupFocusWatcher {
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

        pub fn stop(&self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    impl Drop for PopupFocusWatcher {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub type PhysicalRect = (i32, i32, i32, i32);

    #[derive(Debug, Clone, Copy)]
    pub struct PopupPlatformHooks {
        pub configure_and_place: fn(isize, Option<PhysicalRect>, bool) -> isize,
        pub hide_hwnd: fn(isize),
        pub sample_focus: fn(isize) -> PopupFocusSample,
    }

    static POPUP_PLATFORM_HOOKS: RwLock<Option<PopupPlatformHooks>> = RwLock::new(None);

    fn current_popup_hooks() -> Option<PopupPlatformHooks> {
        POPUP_PLATFORM_HOOKS.read().ok().and_then(|g| *g)
    }

    pub fn register_popup_platform_hooks(hooks: PopupPlatformHooks) {
        if let Ok(mut guard) = POPUP_PLATFORM_HOOKS.write() {
            *guard = Some(hooks);
        }
    }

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

    pub fn hide_popup_window(popup_hwnd: isize) {
        if popup_hwnd == 0 {
            return;
        }
        if let Some(hooks) = current_popup_hooks() {
            (hooks.hide_hwnd)(popup_hwnd);
        }
    }

    pub fn sample_popup_focus(popup_hwnd: isize) -> Option<PopupFocusSample> {
        if popup_hwnd == 0 {
            return None;
        }
        current_popup_hooks().map(|hooks| (hooks.sample_focus)(popup_hwnd))
    }
}

#[cfg(windows)]
pub use win32::*;
