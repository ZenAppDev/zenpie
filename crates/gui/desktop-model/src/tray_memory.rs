use std::sync::RwLock;
use std::time::{Duration, Instant};

pub const TRAY_SSE_ACTIVE_MIN_INTERVAL: Duration = Duration::from_secs(2);

pub const TRAY_SSE_IDLE_MIN_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySyncMode {
    Active,

    Idle,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TrayWindowLifecycle {
    popup_open: bool,
}

impl TrayWindowLifecycle {
    pub const fn new() -> Self {
        Self { popup_open: false }
    }

    pub const fn is_tray_idle(&self) -> bool {
        !self.popup_open
    }

    pub fn on_popup_opening(&mut self) {
        self.popup_open = true;
    }

    pub fn on_popup_closed(&mut self) {
        self.popup_open = false;
    }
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
            | "agents.updated"
            | "ota.updated"
            | "ota.applying"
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
