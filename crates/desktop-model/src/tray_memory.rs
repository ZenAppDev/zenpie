






use std::sync::RwLock;
use std::time::{Duration, Instant};


pub const TRAY_SSE_ACTIVE_MIN_INTERVAL: Duration = Duration::from_secs(2);


pub const TRAY_SSE_IDLE_MIN_INTERVAL: Duration = Duration::from_secs(30);


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySyncMode {
    
    Active,
    
    Idle,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayWindowLifecycle {
    main_window_open: bool,
    popup_open: bool,
    gpu_attached: bool,
    idle_generation: u64,
}

impl TrayWindowLifecycle {
    
    pub const fn new(main_window_open: bool, gpu_attached: bool) -> Self {
        Self {
            main_window_open,
            popup_open: false,
            gpu_attached,
            idle_generation: 0,
        }
    }

    
    pub const fn main_window_open(&self) -> bool {
        self.main_window_open
    }

    
    pub const fn popup_open(&self) -> bool {
        self.popup_open
    }

    
    pub const fn gpu_attached(&self) -> bool {
        self.gpu_attached
    }

    
    pub const fn idle_generation(&self) -> u64 {
        self.idle_generation
    }

    
    pub const fn is_tray_idle(&self) -> bool {
        !self.main_window_open && !self.popup_open
    }

    
    pub fn on_main_window_opening(&mut self) -> u64 {
        self.main_window_open = true;
        self.bump_generation()
    }

    
    pub fn on_main_window_closed(&mut self) -> u64 {
        self.main_window_open = false;
        self.bump_generation()
    }

    
    pub fn on_popup_opening(&mut self) -> u64 {
        self.popup_open = true;
        self.bump_generation()
    }

    
    pub fn on_popup_closed(&mut self) -> u64 {
        self.popup_open = false;
        self.bump_generation()
    }

    
    pub fn set_gpu_attached(&mut self, attached: bool) {
        self.gpu_attached = attached;
    }

    
    
    pub const fn should_detach_gpu(&self, expected_generation: u64) -> bool {
        self.is_tray_idle() && self.gpu_attached && self.idle_generation == expected_generation
    }

    
    
    
    
    
    
    
    pub const fn should_detach_gpu_for_platform(
        &self,
        expected_generation: u64,
        is_windows: bool,
    ) -> bool {
        !is_windows && self.should_detach_gpu(expected_generation)
    }

    
    
    pub const fn should_reclaim_memory(&self, expected_generation: u64) -> bool {
        self.is_tray_idle() && self.idle_generation == expected_generation
    }

    
    
    
    
    
    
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



pub const fn should_start_tray_headless(
    supports_tray_platform: bool,
    tray_runtime_enabled: bool,
    started_minimized: bool,
) -> bool {
    supports_tray_platform && tray_runtime_enabled && started_minimized
}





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


#[derive(Debug, Clone)]
pub struct TrayRefreshThrottle {
    mode: TraySyncMode,
    last_pull: Option<Instant>,
    dirty_while_throttled: bool,
}

impl TrayRefreshThrottle {
    
    pub const fn new(mode: TraySyncMode) -> Self {
        Self {
            mode,
            last_pull: None,
            dirty_while_throttled: false,
        }
    }

    
    pub const fn mode(&self) -> TraySyncMode {
        self.mode
    }

    
    pub fn set_mode(&mut self, mode: TraySyncMode) {
        self.mode = mode;
    }

    
    pub const fn min_interval(&self) -> Duration {
        match self.mode {
            TraySyncMode::Active => TRAY_SSE_ACTIVE_MIN_INTERVAL,
            TraySyncMode::Idle => TRAY_SSE_IDLE_MIN_INTERVAL,
        }
    }

    
    pub fn should_pull_for_sse(&self, now: Instant) -> bool {
        match self.last_pull {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.min_interval(),
        }
    }

    
    pub fn mark_pulled(&mut self, now: Instant) {
        self.last_pull = Some(now);
        self.dirty_while_throttled = false;
    }

    
    pub fn mark_deferred(&mut self) {
        self.dirty_while_throttled = true;
    }

    
    pub const fn has_deferred(&self) -> bool {
        self.dirty_while_throttled
    }

    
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




#[derive(Debug, Clone, Copy)]
pub struct MemoryHooks {
    
    
    pub collect_allocator: fn(),
    
    
    pub trim_working_set: fn(),
}

static MEMORY_HOOKS: RwLock<Option<MemoryHooks>> = RwLock::new(None);


pub fn register_memory_hooks(hooks: MemoryHooks) {
    if let Ok(mut guard) = MEMORY_HOOKS.write() {
        *guard = Some(hooks);
    }
}




pub fn collect_allocator_memory() {
    if let Some(hooks) = MEMORY_HOOKS.read().ok().and_then(|g| *g) {
        (hooks.collect_allocator)();
    }
}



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

        
        let idle_gen = lc.on_main_window_closed();
        assert!(lc.is_tray_idle());
        assert!(lc.should_detach_gpu(idle_gen));
        assert!(!lc.should_detach_gpu_for_platform(idle_gen, true));
        assert!(lc.should_detach_gpu_for_platform(idle_gen, false));
        assert!(lc.should_reclaim_memory(idle_gen));

        
        let popup_gen = lc.on_popup_opening();
        assert_ne!(popup_gen, idle_gen);
        assert!(!lc.is_tray_idle());
        assert!(!lc.should_detach_gpu(idle_gen));
        assert!(!lc.should_reclaim_memory(idle_gen));

        
        let after_popup_gen = lc.on_popup_closed();
        assert!(lc.is_tray_idle());
        assert!(lc.should_detach_gpu(after_popup_gen));

        
        lc.set_gpu_attached(false);
        assert!(!lc.should_detach_gpu(after_popup_gen));
        assert!(lc.should_reclaim_memory(after_popup_gen));

        
        assert!(lc.needs_attach_gpu_before_open(true, false));
        assert!(lc.needs_attach_gpu_before_open(true, true));
        
        assert!(!lc.needs_attach_gpu_before_open(false, false));
        assert!(lc.needs_attach_gpu_before_open(false, true));

        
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

        
        let t1 = t0 + Duration::from_millis(500);
        assert!(!throttle.should_pull_for_sse(t1));
        throttle.mark_deferred();
        assert!(throttle.has_deferred());
        assert_eq!(
            throttle.next_deferred_delay(t1),
            Some(Duration::from_millis(1500))
        );

        
        let t2 = t0 + TRAY_SSE_ACTIVE_MIN_INTERVAL;
        assert!(throttle.should_pull_for_sse(t2));
        assert_eq!(throttle.next_deferred_delay(t2), Some(Duration::ZERO));
        throttle.mark_pulled(t2);
        assert!(!throttle.has_deferred());
        assert_eq!(throttle.next_deferred_delay(t2), None);

        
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
