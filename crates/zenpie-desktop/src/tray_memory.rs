//! Tray-idle window lifecycle, GPU detach/reattach coordination, SSE refresh throttling,
//! and safe allocator/working-set reclamation hooks.
//!
//! This module stays 100% safe Rust inside the `#![forbid(unsafe_code)]` `desktop` library crate.
//! Platform FFI (`mi_collect` via `mimalloc` and Win32 `SetProcessWorkingSetSize`) lives in
//! `crates/desktop/src/main.rs` and registers via [`register_memory_hooks`].

use std::sync::RwLock;
use std::time::{Duration, Instant};

/// Grace period after the last GPUI window closes before switching to headless mode
/// (detaching the Windows D3D11 session & VSync thread, or switching macOS to `Accessory`).
///
/// Gives `WindowsWindow::drop`'s async `DestroyWindow` task time to finish and avoids
/// churning the GPU device during immediate popup-to-main-window or popover-to-menu handoffs.
pub const GPU_DETACH_DELAY: Duration = Duration::from_millis(600);

/// Follow-up delay after GPU detach before running `mi_collect(true)` and OS working-set trim,
/// giving the VSync thread and `session` worker thread time to exit and drop their final handles.
pub const MEMORY_RECLAIM_DELAY: Duration = Duration::from_millis(350);

/// Minimum interval between SSE-triggered tray snapshot pulls while a window or popup is active.
pub const TRAY_SSE_ACTIVE_MIN_INTERVAL: Duration = Duration::from_secs(2);

/// Minimum interval between SSE-triggered tray snapshot pulls while completely hidden in tray.
pub const TRAY_SSE_IDLE_MIN_INTERVAL: Duration = Duration::from_secs(30);

/// Operating mode for the background tray sync worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySyncMode {
    /// Main window or a tray popup is visible; keep full snapshot (including local agents) fresh.
    Active,
    /// Zero windows visible; drop heavy idle caches (`LocalHost`) and throttle SSE refreshes.
    Idle,
}

/// Pure state machine coordinating main-window, tray-popup, and GPU-session lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayWindowLifecycle {
    main_window_open: bool,
    popup_open: bool,
    gpu_attached: bool,
    idle_generation: u64,
}

impl TrayWindowLifecycle {
    /// Initialize lifecycle state at application startup.
    pub const fn new(main_window_open: bool, gpu_attached: bool) -> Self {
        Self {
            main_window_open,
            popup_open: false,
            gpu_attached,
            idle_generation: 0,
        }
    }

    /// Whether the main window is currently open (or in the process of opening).
    pub const fn main_window_open(&self) -> bool {
        self.main_window_open
    }

    /// Whether a tray mini popover or quick menu popup is currently open.
    pub const fn popup_open(&self) -> bool {
        self.popup_open
    }

    /// Whether the platform is currently in windowed mode (GPU attached on Windows; Regular on macOS).
    pub const fn gpu_attached(&self) -> bool {
        self.gpu_attached
    }

    /// Monotonic transition token used to cancel stale deferred detach/reclaim timers.
    pub const fn idle_generation(&self) -> u64 {
        self.idle_generation
    }

    /// Returns `true` when neither the main window nor any tray popup is open.
    pub const fn is_tray_idle(&self) -> bool {
        !self.main_window_open && !self.popup_open
    }

    /// Mark the main window as opening/open and invalidate any pending idle timer.
    pub fn on_main_window_opening(&mut self) -> u64 {
        self.main_window_open = true;
        self.bump_generation()
    }

    /// Mark the main window as closed and return a fresh generation for deferred idle cleanup.
    pub fn on_main_window_closed(&mut self) -> u64 {
        self.main_window_open = false;
        self.bump_generation()
    }

    /// Mark a tray popup as opening/open and invalidate any pending idle timer.
    pub fn on_popup_opening(&mut self) -> u64 {
        self.popup_open = true;
        self.bump_generation()
    }

    /// Mark the active tray popup as closed and return a fresh generation for deferred idle cleanup.
    pub fn on_popup_closed(&mut self) -> u64 {
        self.popup_open = false;
        self.bump_generation()
    }

    /// Record whether the platform graphics/windowing session is currently attached.
    pub fn set_gpu_attached(&mut self, attached: bool) {
        self.gpu_attached = attached;
    }

    /// Returns `true` when the deferred GPU-detach timer still matches the latest state and
    /// all windows remain closed.
    pub const fn should_detach_gpu(&self, expected_generation: u64) -> bool {
        self.is_tray_idle() && self.gpu_attached && self.idle_generation == expected_generation
    }

    /// Platform-aware GPU/windowing detach decision on tray idle.
    ///
    /// - **Windows (`is_windows = true`)**: returns `false` so the D3D11 device & DXGI factory
    ///   stay warm across tray-idle periods, avoiding 1–4s hybrid-GPU `D3D11CreateDevice` stalls
    ///   whenever the user clicks the tray icon.
    /// - **macOS (`is_windows = false`)**: returns `true` so the app switches back to `Accessory`
    ///   (hiding the Dock icon) when all windows are closed.
    pub const fn should_detach_gpu_for_platform(
        &self,
        expected_generation: u64,
        is_windows: bool,
    ) -> bool {
        !is_windows && self.should_detach_gpu(expected_generation)
    }

    /// Returns `true` when the deferred memory-reclaim timer still matches the latest state and
    /// all windows remain closed.
    pub const fn should_reclaim_memory(&self, expected_generation: u64) -> bool {
        self.is_tray_idle() && self.idle_generation == expected_generation
    }

    /// Whether the platform must switch from `Headless` back to `Windowed` before opening a window.
    ///
    /// - On **Windows**, GPUI's `WindowsPlatform::open_window` requires an active `D3D11Session`
    ///   for both main windows and `WindowKind::PopUp` tray popups.
    /// - On **macOS**, `Accessory` (headless) mode can render menu-bar popups without flashing
    ///   the Dock icon, so only reopening the main window switches back to `Regular` (`Windowed`).
    pub const fn needs_attach_gpu_before_open(&self, is_windows: bool, opening_main: bool) -> bool {
        if self.gpu_attached {
            false
        } else if is_windows {
            true
        } else {
            opening_main
        }
    }

    fn bump_generation(&mut self) -> u64 {
        self.idle_generation = self.idle_generation.wrapping_add(1);
        self.idle_generation
    }
}

/// Decide whether `zenpie-desktop` should boot directly into headless tray mode without creating
/// the main GPUI window or attaching a GPU session (e.g. OS login autostart with `--minimized`).
pub const fn should_start_tray_headless(
    supports_tray_platform: bool,
    tray_runtime_enabled: bool,
    started_minimized: bool,
) -> bool {
    supports_tray_platform && tray_runtime_enabled && started_minimized
}

/// Filter gateway SSE events for the lightweight tray sync worker.
///
/// Drops keepalive/heartbeat frames and unknown noise so tray-idle mode never allocates or
/// polls HTTP endpoints when nothing relevant to the tray summary changed.
pub fn should_process_tray_sse_event(event: &str) -> bool {
    let trimmed = event.trim();
    if trimmed.is_empty() || matches!(trimmed, "heartbeat" | "ping" | "keepalive") {
        return false;
    }
    matches!(
        trimmed,
        "monitor.updated"
            | "hello"
            | "resync"
            | "config.changed"
            | "keypool.changed"
            | "provider.models_updated"
            | "models.policy_updated"
            | "web_search.policy_changed"
            | "network.updated"
            | "router.changed"
            | "mcp.changed"
            | "skills.changed"
            | "sync.status_changed"
    ) || trimmed.starts_with("plugin.")
        || trimmed.starts_with("peer.")
}

/// Coalesces rapid gateway SSE bursts and slows tray background polling when hidden to tray.
#[derive(Debug, Clone)]
pub struct TrayRefreshThrottle {
    mode: TraySyncMode,
    last_pull: Option<Instant>,
    dirty_while_throttled: bool,
}

impl TrayRefreshThrottle {
    /// Construct a throttle initialized in `mode`.
    pub const fn new(mode: TraySyncMode) -> Self {
        Self {
            mode,
            last_pull: None,
            dirty_while_throttled: false,
        }
    }

    /// Current sync mode (`Active` vs `Idle`).
    pub const fn mode(&self) -> TraySyncMode {
        self.mode
    }

    /// Switch between `Active` and `Idle` throttling intervals.
    pub fn set_mode(&mut self, mode: TraySyncMode) {
        self.mode = mode;
    }

    /// Active minimum interval between SSE-triggered pulls.
    pub const fn min_interval(&self) -> Duration {
        match self.mode {
            TraySyncMode::Active => TRAY_SSE_ACTIVE_MIN_INTERVAL,
            TraySyncMode::Idle => TRAY_SSE_IDLE_MIN_INTERVAL,
        }
    }

    /// Whether an incoming SSE event at `now` should trigger an immediate snapshot pull.
    pub fn should_pull_for_sse(&self, now: Instant) -> bool {
        match self.last_pull {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.min_interval(),
        }
    }

    /// Record that a snapshot pull just ran at `now`, clearing any deferred dirty flag.
    pub fn mark_pulled(&mut self, now: Instant) {
        self.last_pull = Some(now);
        self.dirty_while_throttled = false;
    }

    /// Record that an SSE event arrived inside the throttle window and should flush later.
    pub fn mark_deferred(&mut self) {
        self.dirty_while_throttled = true;
    }

    /// Whether a throttled SSE event is waiting to flush.
    pub const fn has_deferred(&self) -> bool {
        self.dirty_while_throttled
    }

    /// Remaining wait time until a deferred SSE refresh may run, or `None` if nothing is pending.
    pub fn next_deferred_delay(&self, now: Instant) -> Option<Duration> {
        if !self.dirty_while_throttled {
            return None;
        }
        let Some(prev) = self.last_pull else {
            return Some(Duration::ZERO);
        };
        let elapsed = now.saturating_duration_since(prev);
        Some(self.min_interval().saturating_sub(elapsed))
    }
}

// ---------------------------------------------------------------- Safe memory reclamation hooks

/// Platform memory reclamation callbacks registered once by `crates/desktop/src/main.rs`.
#[derive(Debug, Clone, Copy)]
pub struct MemoryHooks {
    /// Force the global allocator (`mimalloc`) to collect and decommit freed pages for the
    /// calling thread and abandoned arenas (`mi_collect(true)`).
    pub collect_allocator: fn(),
    /// Ask the OS to trim unreferenced resident pages from the process working set
    /// (Windows `SetProcessWorkingSetSize(-1, -1)`; no-op on platforms without a direct equivalent).
    pub trim_working_set: fn(),
}

static MEMORY_HOOKS: RwLock<Option<MemoryHooks>> = RwLock::new(None);

/// Register process-wide allocator collection and working-set trimming hooks.
pub fn register_memory_hooks(hooks: MemoryHooks) {
    if let Ok(mut guard) = MEMORY_HOOKS.write() {
        *guard = Some(hooks);
    }
}

/// Run the registered allocator collection hook (`mi_collect(true)`) on the current thread.
///
/// Safe to call from any thread (for example, `zenpie-tray-sync` after releasing `LocalHost`).
pub fn collect_allocator_memory() {
    if let Some(hooks) = MEMORY_HOOKS.read().ok().and_then(|g| *g) {
        (hooks.collect_allocator)();
    }
}

/// Run full tray-idle memory reclamation: force allocator collection/decommit, then trim the
/// OS working set. Safe no-op when hooks are not registered (e.g. headless library tests).
pub fn reclaim_tray_idle_memory() {
    if let Some(hooks) = MEMORY_HOOKS.read().ok().and_then(|g| *g) {
        (hooks.collect_allocator)();
        (hooks.trim_working_set)();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn lifecycle_transitions_and_generation_cancellation() {
        let mut lc = TrayWindowLifecycle::new(true, true);
        assert!(!lc.is_tray_idle());
        assert!(!lc.needs_attach_gpu_before_open(true, true));

        // Close main window -> tray idle, eligible for GPU detach on macOS, kept warm on Windows.
        let idle_gen = lc.on_main_window_closed();
        assert!(lc.is_tray_idle());
        assert!(lc.should_detach_gpu(idle_gen));
        assert!(!lc.should_detach_gpu_for_platform(idle_gen, true));
        assert!(lc.should_detach_gpu_for_platform(idle_gen, false));
        assert!(lc.should_reclaim_memory(idle_gen));

        // Opening a tray popup cancels the previous idle generation.
        let popup_gen = lc.on_popup_opening();
        assert_ne!(popup_gen, idle_gen);
        assert!(!lc.is_tray_idle());
        assert!(!lc.should_detach_gpu(idle_gen));
        assert!(!lc.should_reclaim_memory(idle_gen));

        // Closing the popup makes the app tray-idle again under a new generation.
        let after_popup_gen = lc.on_popup_closed();
        assert!(lc.is_tray_idle());
        assert!(lc.should_detach_gpu(after_popup_gen));

        // Once GPU is detached, detach is no longer needed, but memory reclaim still is.
        lc.set_gpu_attached(false);
        assert!(!lc.should_detach_gpu(after_popup_gen));
        assert!(lc.should_reclaim_memory(after_popup_gen));

        // Windows needs GPU re-attached for BOTH popups and main window.
        assert!(lc.needs_attach_gpu_before_open(true, false));
        assert!(lc.needs_attach_gpu_before_open(true, true));
        // macOS only needs Windowed (Regular) when reopening the main window, not for popups.
        assert!(!lc.needs_attach_gpu_before_open(false, false));
        assert!(lc.needs_attach_gpu_before_open(false, true));

        // Reopening main window invalidates any pending post-detach reclaim timer.
        let reopen_gen = lc.on_main_window_opening();
        assert_ne!(reopen_gen, after_popup_gen);
        assert!(!lc.should_reclaim_memory(after_popup_gen));
        assert!(!lc.is_tray_idle());
    }

    #[test]
    fn minimized_autostart_starts_headless_only_when_tray_enabled() {
        assert!(should_start_tray_headless(true, true, true));
        assert!(!should_start_tray_headless(true, true, false));
        assert!(!should_start_tray_headless(true, false, true));
        assert!(!should_start_tray_headless(false, true, true));
    }

    #[test]
    fn sse_filter_drops_heartbeats_and_noise_but_keeps_state_events() {
        assert!(!should_process_tray_sse_event(""));
        assert!(!should_process_tray_sse_event("   "));
        assert!(!should_process_tray_sse_event("heartbeat"));
        assert!(!should_process_tray_sse_event("ping"));
        assert!(!should_process_tray_sse_event("unknown.debug.frame"));

        for ev in [
            "monitor.updated",
            "hello",
            "resync",
            "config.changed",
            "router.changed",
            "web_search.policy_changed",
            "mcp.changed",
            "skills.changed",
            "plugin.state_changed",
            "peer.state_changed",
        ] {
            assert!(
                should_process_tray_sse_event(ev),
                "expected tray SSE filter to accept `{ev}`"
            );
        }
    }

    #[test]
    fn refresh_throttle_coalesces_active_and_slows_down_in_idle() {
        let t0 = Instant::now();
        let mut throttle = TrayRefreshThrottle::new(TraySyncMode::Active);
        assert!(throttle.should_pull_for_sse(t0));
        throttle.mark_pulled(t0);

        // Within active 2s window -> throttled, marks deferred.
        let t1 = t0 + Duration::from_millis(500);
        assert!(!throttle.should_pull_for_sse(t1));
        throttle.mark_deferred();
        assert!(throttle.has_deferred());
        assert_eq!(
            throttle.next_deferred_delay(t1),
            Some(Duration::from_millis(1500))
        );

        // After 2s -> eligible to flush.
        let t2 = t0 + TRAY_SSE_ACTIVE_MIN_INTERVAL;
        assert!(throttle.should_pull_for_sse(t2));
        assert_eq!(throttle.next_deferred_delay(t2), Some(Duration::ZERO));
        throttle.mark_pulled(t2);
        assert!(!throttle.has_deferred());
        assert_eq!(throttle.next_deferred_delay(t2), None);

        // Switching to Idle extends interval to 30s.
        throttle.set_mode(TraySyncMode::Idle);
        let t3 = t2 + Duration::from_secs(10);
        assert!(!throttle.should_pull_for_sse(t3));
        throttle.mark_deferred();
        assert_eq!(
            throttle.next_deferred_delay(t3),
            Some(Duration::from_secs(20))
        );

        let t4 = t2 + TRAY_SSE_IDLE_MIN_INTERVAL;
        assert!(throttle.should_pull_for_sse(t4));
        assert_eq!(throttle.next_deferred_delay(t4), Some(Duration::ZERO));
    }

    #[test]
    fn memory_hooks_dispatch_collect_and_trim_in_order() {
        static COLLECTS: AtomicUsize = AtomicUsize::new(0);
        static TRIMS: AtomicUsize = AtomicUsize::new(0);

        fn mock_collect() {
            COLLECTS.fetch_add(1, Ordering::SeqCst);
        }
        fn mock_trim() {
            assert!(
                COLLECTS.load(Ordering::SeqCst) > TRIMS.load(Ordering::SeqCst),
                "allocator collection must precede working-set trim"
            );
            TRIMS.fetch_add(1, Ordering::SeqCst);
        }

        register_memory_hooks(MemoryHooks {
            collect_allocator: mock_collect,
            trim_working_set: mock_trim,
        });

        let c0 = COLLECTS.load(Ordering::SeqCst);
        let t0 = TRIMS.load(Ordering::SeqCst);

        collect_allocator_memory();
        assert_eq!(COLLECTS.load(Ordering::SeqCst), c0 + 1);
        assert_eq!(TRIMS.load(Ordering::SeqCst), t0);

        reclaim_tray_idle_memory();
        assert_eq!(COLLECTS.load(Ordering::SeqCst), c0 + 2);
        assert_eq!(TRIMS.load(Ordering::SeqCst), t0 + 1);
    }
}
