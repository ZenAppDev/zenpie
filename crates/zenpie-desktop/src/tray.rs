//! Cross-platform System Tray state, popover anchor math, close-to-tray policy,
//! native right-click menu model, and lightweight background live sync.
//!
//! This module stays 100% safe Rust inside the `#![forbid(unsafe_code)]` `zenpie-desktop`
//! library crate. Platform-specific Win32 cursor/monitor/DPI and borderless popup
//! FFI lives in `crates/zenpie/src/gui.rs` and registers via [`register_anchor_probe`]
//! and [`register_popup_platform_hooks`].

mod geometry;
mod popup;
mod snapshot;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_agents;
#[cfg(test)]
mod tests_mcp_quota;
mod updates;
mod worker;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use zenpie_api::RequestTrace;

use crate::plugins::BatchUpdateOutcome;
use crate::shell::PageId;

pub use self::geometry::{
    AnchorProbe, OpenButtonPlacement, POPOVER_DEFAULT_HEIGHT, POPOVER_EDGE_GAP,
    POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT, POPOVER_SCREEN_MARGIN,
    POPOVER_WIDTH, PopoverAnchorEdge, PopoverPlacement, QUICK_MENU_MAX_HEIGHT,
    QUICK_MENU_MIN_HEIGHT, QUICK_MENU_WIDTH, RectF, TrayAnchor, compute_anchored_popup_placement,
    compute_popover_placement, compute_quick_menu_placement, infer_anchor_edge,
    logical_rect_to_physical, normalize_scale_factor, open_button_placement,
    physical_rect_to_logical, point_in_physical_rect, reconcile_tray_icon_rect,
    register_anchor_probe, resolve_anchor,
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
pub use self::worker::{
    TraySyncHandle, spawn_tray_sync_worker, spawn_tray_sync_worker_with_callbacks,
    spawn_tray_sync_worker_with_options,
};

/// Quick menu item ID: open/focus the main ZenPie window.
pub const MENU_ID_OPEN: &str = "zenpie.tray.open";
/// Quick menu item ID: local gateway status / pause-resume toggle.
pub const MENU_ID_GATEWAY: &str = "zenpie.tray.gateway";
/// Quick menu item ID: copy local inference endpoint URL.
pub const MENU_ID_COPY_ADDR: &str = "zenpie.tray.copy_addr";
/// Quick menu item ID: check for updates (or view available version).
pub const MENU_ID_UPDATE: &str = "zenpie.tray.update";
/// Quick menu item ID: quit desktop UI only while keeping `zenpie` running.
pub const MENU_ID_QUIT_UI: &str = "zenpie.tray.quit_ui";
/// Quick menu item ID: stop local `zenpie` and quit desktop UI completely.
pub const MENU_ID_QUIT_ALL: &str = "zenpie.tray.quit_all";

// ---------------------------------------------------------------- Close-to-tray decision

/// Outcome of intercepting main-window close (`window.on_window_should_close`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Hide the main window to the system tray and keep `zenpie` + SSE alive.
    HideToTray,
    /// Allow the window to close and proceed with clean application shutdown.
    AllowClose,
}

/// Pure inputs determining whether closing the main window hides to tray or exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseDecisionInput {
    /// Whether an active OS system tray is available on this platform (`true` on Windows/macOS).
    pub supports_tray: bool,
    /// User's persisted `close_to_tray` preference (`DesktopPrefs.close_to_tray`).
    pub close_to_tray_pref: bool,
    /// Whether the user explicitly clicked `退出 ZenPie` or triggered an app-wide Quit.
    pub explicit_quit: bool,
    /// Whether `--demo` mode is active.
    pub demo_mode: bool,
    /// Whether `--exit-after-ms` headless smoke/screenshot mode is active.
    pub has_exit_after: bool,
}

/// Pure decision function for main-window close interception.
///
/// Honors `PRODUCT.md`: Linux (without tray) always exits cleanly, `--demo` / `--exit-after-ms`
/// always exit cleanly, explicit Quit always exits cleanly, and Windows/macOS hide to tray when
/// `close_to_tray` is enabled.
pub const fn decide_window_close(input: CloseDecisionInput) -> CloseAction {
    if input.explicit_quit
        || input.demo_mode
        || input.has_exit_after
        || !input.supports_tray
        || !input.close_to_tray_pref
    {
        CloseAction::AllowClose
    } else {
        CloseAction::HideToTray
    }
}

const TRAY_CLICK_REOPEN_SUPPRESSION: Duration = Duration::from_millis(500);

/// Cache TTL (`60s`) for tray popover provider quota reads so repeatedly opening or switching to
/// the `用量` tab serves cached quotas without hammering upstream providers.
pub const TRAY_QUOTA_CACHE_TTL: Duration = Duration::from_secs(60);

/// Decide whether the tray sync worker should query provider quotas now.
///
/// Explicit manual refreshes (`force = true`) always run; passive tab opens/switches only fetch
/// when no quota snapshot has been fetched yet or the 60-second cache TTL has expired.
pub fn should_refresh_tray_quotas(last_fetched_elapsed: Option<Duration>, force: bool) -> bool {
    force || last_fetched_elapsed.is_none_or(|elapsed| elapsed >= TRAY_QUOTA_CACHE_TTL)
}

/// Decide whether an OS reopen event should restore the main window.
///
/// macOS can emit `applicationShouldHandleReopen` while a status-item click is opening the tray
/// popover. Suppress only that adjacent reopen event; a later Dock reopen still opens the main window.
pub fn should_show_main_on_reopen(last_tray_click_elapsed: Option<Duration>) -> bool {
    last_tray_click_elapsed.is_none_or(|elapsed| elapsed >= TRAY_CLICK_REOPEN_SUPPRESSION)
}

// ---------------------------------------------------------------- Tray events, summary & menu

/// Scope controlling whether local `zenpie` is kept running or stopped when exiting desktop UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitScope {
    /// Exit desktop UI only and detach cleanly so `zenpie` keeps serving AI tools in background.
    UiOnly,
    /// Stop local `zenpie` (whether desktop-spawned or attached) and then exit desktop UI.
    All,
    /// Default window-close/OS-quit behavior: stop `zenpie` only if desktop spawned it, else detach.
    OwnedOnly,
}

impl QuitScope {
    /// Pure helper deciding whether `zenpie` should be stopped given whether desktop spawned it.
    pub const fn should_stop_daemon(self, owned_daemon: bool) -> bool {
        match self {
            Self::UiOnly => false,
            Self::All => true,
            Self::OwnedOnly => owned_daemon,
        }
    }
}

/// High-level events emitted by the system tray icon, quick menu, or mini popover.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayEvent {
    /// Toggle the `440px` frosted mini popover anchored near the tray icon (left-click).
    TogglePopover(Option<TrayAnchor>),
    /// Toggle the `248px` CPUI-rendered frosted quick menu anchored near the tray icon (right-click).
    ToggleQuickMenu(Option<TrayAnchor>),
    /// Open and focus the main ZenPie window (optionally targeting a page).
    OpenMainWindow(Option<PageId>),
    /// Open and focus the main ZenPie window on `PageId::Agents` and expand the specified tool.
    OpenAgentInMainWindow(String),
    /// Open and focus the main ZenPie window on `PageId::Requests` and open the trace detail drawer.
    OpenTraceInMainWindow(String),
    /// Immediately update the per-agent context window cap (`None` = follow global policy).
    SetAgentContextCap {
        /// Canonical agent ID (e.g. `"claude"`, `"codex"`, `"opencode"`).
        agent_id: String,
        /// Token cap (`None` removes the per-agent override).
        cap: Option<u64>,
    },
    /// Pause or resume the local `zenpie` service.
    ToggleGateway,
    /// Trigger an immediate update check (respecting network proxy config).
    CheckUpdates,
    /// Directly check, download, verify, and apply/relaunch an available desktop update (or apply
    /// safe ADR-0013 plugin updates when the desktop binary is already up to date).
    UpdateNow,
    /// Emitted by the tray sync worker once an OTA `--relaunch` replacer is armed and local
    /// `zenpie` has been drained, instructing the app coordinator to tear down cleanly and exit.
    QuitForUpdate,
    /// Ensure provider quotas are populated using the 60-second cache (fetches only if empty/stale).
    EnsureQuotasCached,
    /// Trigger an explicit manual provider quota refresh from the mini popover `用量` tab.
    RefreshQuotas,
    /// Request an immediate lightweight snapshot refresh.
    RefreshNow,
    /// Exit the desktop UI cleanly while leaving local `zenpie` running in the background.
    QuitUiOnly,
    /// Stop the local `zenpie` service (spawned or attached) and exit ZenPie completely.
    QuitAll,
}

/// Compact runtime summary displayed in the tray tooltip, native menu, and mini popover header/footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayStatusSummary {
    /// Whether the local `zenpie` service is currently reachable and healthy.
    pub gateway_running: bool,
    /// Inference listener address (e.g. `127.0.0.1:3625`).
    pub gateway_addr: String,
    /// Number of detected/configured AI tools (`opencode`, `claude`, `codex`, `zed`, etc.).
    pub active_agents: usize,
    /// Number of gateway requests recorded in the current day window.
    pub today_requests: u64,
    /// Total input + output tokens recorded in the current day window.
    pub today_tokens: u64,
    /// Average inference latency in milliseconds (if any inference requests occurred).
    pub avg_latency_ms: Option<u64>,
    /// Authoritative `Status.mcp_enabled` flag.
    pub mcp_enabled: bool,
    /// Authoritative `Status.skills_enabled` flag.
    pub skills_enabled: bool,
    /// Available new desktop version without leading `v` (e.g. `"0.5.0"`), if an update was found.
    pub update_version: Option<String>,
}

impl Default for TrayStatusSummary {
    fn default() -> Self {
        Self {
            gateway_running: false,
            gateway_addr: format!("127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT),
            active_agents: 0,
            today_requests: 0,
            today_tokens: 0,
            avg_latency_ms: None,
            mcp_enabled: false,
            skills_enabled: false,
            update_version: None,
        }
    }
}

/// Unified quick-switch decimal context window presets shared by tray popover and desktop AI Tools pages.
pub const TRAY_CONTEXT_PRESETS: &[(&str, u64)] = &[
    ("128K", 128_000),
    ("200K", 200_000),
    ("256K", 256_000),
    ("512K", 512_000),
    ("1M", 1_000_000),
];

/// Match a stored context-cap token value against a preset value, accepting both canonical decimal
/// values (`512_000`) and legacy binary power-of-two values (`524_288`) for backward compatibility.
pub fn matches_context_cap_preset(current: Option<u64>, preset: Option<u64>) -> bool {
    match (current, preset) {
        (None, None) => true,
        (Some(v), Some(128_000 | 131_072)) => matches!(v, 128_000 | 131_072),
        (Some(v), Some(200_000)) => v == 200_000,
        (Some(v), Some(256_000 | 262_144)) => matches!(v, 256_000 | 262_144),
        (Some(v), Some(512_000 | 524_288)) => matches!(v, 512_000 | 524_288),
        (Some(v), Some(1_000_000 | 1_048_576)) => matches!(v, 1_000_000 | 1_048_576),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Format context window token caps compactly (`512000` / `524288 -> 512K`, `200000 -> 200K`, `1000000` / `1048576 -> 1M`).
pub fn format_tray_context_cap(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_048_576) {
            format!("{}M", tokens / 1_048_576)
        } else if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) && !tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_024)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

/// Compact AI tool row rendered in the mini popover `AI 工具` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayAgentItem {
    /// Agent plugin ID (e.g. `"agent-claude"`).
    pub id: String,
    /// Canonical agent key used by `ModelPolicyDto` (e.g. `"claude"`).
    pub agent_id: String,
    /// Friendly display name (e.g. `"Claude Code"`).
    pub name: String,
    /// Effective active model name (agent-specific override or gateway default route).
    pub active_model: String,
    /// Short provider label (e.g. `"Anthropic"`, `"OpenAI"`, `"本地默认"`).
    pub provider_badge: String,
    /// Whether this tool has already been synced with ZenPie.
    pub synced: bool,
    /// Ownership mode label (`合并同步` / `完全接管` / `仅保留本地`).
    pub mode_label: String,
    /// Explicit per-agent context cap override (`None` = follow global policy).
    pub context_cap: Option<u64>,
    /// Global gateway context cap used when `context_cap` is `None`.
    pub global_context_cap: Option<u64>,
}

/// Compact provider quota progress row rendered in the mini popover `用量` tab.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayQuotaItem {
    /// Owning provider plugin identifier (used for consistent cross-window hide/reorder keys).
    pub plugin_id: String,
    /// Provider identifier.
    pub provider_id: String,
    /// Human-readable provider / plan label.
    pub label: String,
    /// Usage percentage (`0.0..=100.0`), when bounded by a quota window.
    pub used_pct: Option<f32>,
    /// Compact remaining or balance label (e.g. `"剩余 68%"`, `"$14.20"`).
    pub remaining_text: String,
    /// Optional reset or tier caption.
    pub reset_hint: Option<String>,
    /// Whether the provider account is healthy.
    pub healthy: bool,
}

/// Compact MCP capability or server summary rendered in the mini popover `工具与技能` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMcpItem {
    /// Canonical matrix assignment ID (`github`, `tool:tools-web-search`, `peer:node-1`, etc.).
    pub id: String,
    /// Plain everyday-Chinese display label.
    pub label: String,
    /// Endpoint URL.
    pub url: String,
}

impl TrayMcpItem {
    /// Jargon-free right-side tag shown beside the item label in the tray popover.
    pub fn display_tag(&self) -> &str {
        if self.id.starts_with(crate::matrix::TOOL_PREFIX) {
            "扩展工具"
        } else if self.id.starts_with(crate::matrix::PEER_PREFIX) {
            "远程服务"
        } else {
            &self.id
        }
    }
}

/// Compact live in-flight request row rendered at the top of the mini popover `请求记录` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayInFlightItem {
    /// Cross-node request trace ID.
    pub request_id: String,
    /// Model or MCP tool target name.
    pub target: String,
    /// Friendly AI tool display name.
    pub agent_label: String,
    /// Current live execution phase.
    pub phase: zenpie_api::RequestPhase,
    /// Concise everyday-Chinese phase label (`连接中` / `思考中` / `调用工具` / `回答中`).
    pub phase_label: String,
    /// Active tool name while `phase == RequestPhase::ToolCalling`.
    pub active_tool: Option<String>,
    /// Streaming output token estimate while `phase == RequestPhase::Answering`.
    pub output_tokens_est: Option<u64>,
}

/// Compact recent gateway request row rendered in the mini popover `请求记录` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayRequestItem {
    /// Cross-node request trace ID.
    pub request_id: String,
    /// Compact `HH:MM:SS` timestamp label.
    pub time_label: String,
    /// Model or MCP tool target name.
    pub target: String,
    /// Friendly AI tool display name (e.g. `Claude Code`, `Pi`, `本地客户端`).
    pub agent_label: String,
    /// Compact latency label (e.g. `412 ms`, `1.4 s`).
    pub latency_label: String,
    /// HTTP status code returned to caller (`0` when unavailable).
    pub status: u16,
    /// Whether this request failed or returned an error status.
    pub is_error: bool,
    /// Compact token summary (e.g. `1.2K Token`), if reported.
    pub tokens_label: Option<String>,
    /// Number of model tool calls triggered in this response.
    pub tool_call_count: u32,
}

/// Lifecycle phase of an in-place tray update (`check -> download -> apply -> relaunch`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TrayUpdatePhase {
    /// No active update operation.
    #[default]
    Idle,
    /// Checking for application and/or safe plugin updates.
    Checking,
    /// Downloading and verifying a staged application OTA package.
    Downloading {
        /// Target desktop version without leading `v`.
        version: String,
    },
    /// Draining local `zenpie` and arming the atomic `--relaunch` replacer.
    Applying {
        /// Target desktop version without leading `v`.
        version: String,
    },
    /// Staged and verified update ready to apply & restart.
    Ready {
        /// Target desktop version without leading `v`.
        version: String,
    },
    /// Last check/download/apply attempt failed with a user-facing reason.
    Failed(String),
}

impl TrayUpdatePhase {
    /// Returns `true` while a tray update check, download, or apply step is actively running
    /// (used to guard against re-entrant clicks).
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Applying { .. }
        )
    }
}

/// Full lightweight snapshot shared between the background sync worker, tray menu, and mini popover.
#[derive(Debug, Clone, PartialEq)]
pub struct TraySnapshot {
    /// Core live status summary.
    pub summary: TrayStatusSummary,
    /// Gateway uptime in seconds.
    pub uptime_secs: u64,
    /// Gateway or desktop version string.
    pub version: String,
    /// Whether running in `--demo` mode.
    pub demo_mode: bool,
    /// Whether a gateway pause/resume transition is currently in progress.
    pub gateway_busy: bool,
    /// Whether an update check/download/apply is currently running.
    pub checking_updates: bool,
    /// Fine-grained phase of the tray update lifecycle.
    pub update_phase: TrayUpdatePhase,
    /// Short transient status message (e.g. update check result or error).
    pub status_notice: Option<String>,
    /// Detected AI tools with active model and provider badge.
    pub agents: Vec<TrayAgentItem>,
    /// On-demand provider quota rows.
    pub quotas: Vec<TrayQuotaItem>,
    /// Whether provider quotas are currently refreshing.
    pub quotas_loading: bool,
    /// Configured remote MCP servers.
    pub mcp_servers: Vec<TrayMcpItem>,
    /// Live in-flight gateway requests updated immediately from `request.phase` SSE events.
    pub in_flight: Vec<TrayInFlightItem>,
    /// Latest gateway request traces (capped at 20, sliced from already-fetched traces).
    pub recent_requests: Vec<TrayRequestItem>,
    /// Whether an active usage observer plugin is available for persistent usage & trace history.
    pub usage_available: bool,
    /// Number of enabled/available skills.
    pub skills_count: usize,
    /// Unix timestamp (seconds) of the last successful sync.
    pub last_synced_secs: Option<u64>,
}

impl Default for TraySnapshot {
    fn default() -> Self {
        Self {
            summary: TrayStatusSummary::default(),
            uptime_secs: 0,
            version: env!("CARGO_PKG_VERSION").to_string(),
            demo_mode: false,
            gateway_busy: false,
            checking_updates: false,
            update_phase: TrayUpdatePhase::Idle,
            status_notice: None,
            agents: Vec::new(),
            quotas: Vec::new(),
            quotas_loading: false,
            mcp_servers: Vec::new(),
            in_flight: Vec::new(),
            recent_requests: Vec::new(),
            usage_available: true,
            skills_count: 0,
            last_synced_secs: None,
        }
    }
}

impl TraySnapshot {
    /// Realistic demo snapshot for `--demo` previews and visual verification.
    pub fn demo() -> Self {
        Self {
            summary: TrayStatusSummary {
                gateway_running: true,
                gateway_addr: "127.0.0.1:3625".into(),
                active_agents: 3,
                today_requests: 148,
                today_tokens: 426_800,
                avg_latency_ms: Some(412),
                mcp_enabled: true,
                skills_enabled: true,
                update_version: None,
            },
            uptime_secs: 7_920,
            version: env!("CARGO_PKG_VERSION").to_string(),
            demo_mode: true,
            gateway_busy: false,
            checking_updates: false,
            update_phase: TrayUpdatePhase::Idle,
            status_notice: None,
            agents: vec![
                TrayAgentItem {
                    id: "agent-demo-alpha".into(),
                    agent_id: "demo-alpha".into(),
                    name: "Alpha CLI".into(),
                    active_model: "model-alpha-pro".into(),
                    provider_badge: "Provider A".into(),
                    synced: true,
                    mode_label: "合并同步".into(),
                    context_cap: Some(524_288),
                    global_context_cap: Some(524_288),
                },
                TrayAgentItem {
                    id: "agent-demo-beta".into(),
                    agent_id: "demo-beta".into(),
                    name: "Beta CLI".into(),
                    active_model: "model-beta-coder".into(),
                    provider_badge: "Provider B".into(),
                    synced: true,
                    mode_label: "合并同步".into(),
                    context_cap: None,
                    global_context_cap: Some(524_288),
                },
                TrayAgentItem {
                    id: "agent-demo-gamma".into(),
                    agent_id: "demo-gamma".into(),
                    name: "Gamma CLI".into(),
                    active_model: "model-gamma-fast".into(),
                    provider_badge: "Provider C".into(),
                    synced: true,
                    mode_label: "合并同步".into(),
                    context_cap: Some(200_000),
                    global_context_cap: Some(524_288),
                },
            ],
            quotas: vec![
                TrayQuotaItem {
                    plugin_id: "provider-demo".into(),
                    provider_id: "demo-provider-a".into(),
                    label: "Provider A".into(),
                    used_pct: Some(34.0),
                    remaining_text: "剩余 66%".into(),
                    reset_hint: Some("5 小时窗口".into()),
                    healthy: true,
                },
                TrayQuotaItem {
                    plugin_id: "provider-demo".into(),
                    provider_id: "demo-provider-b".into(),
                    label: "Provider B".into(),
                    used_pct: Some(18.0),
                    remaining_text: "剩余 82%".into(),
                    reset_hint: Some("今日配额".into()),
                    healthy: true,
                },
            ],
            quotas_loading: false,
            mcp_servers: vec![
                TrayMcpItem {
                    id: "tool:demo-search".into(),
                    label: "联网搜索工具".into(),
                    url: "http://127.0.0.1:3625/mcp".into(),
                },
                TrayMcpItem {
                    id: "tool:demo-media".into(),
                    label: "多模态生成工具".into(),
                    url: "http://127.0.0.1:3625/mcp".into(),
                },
                TrayMcpItem {
                    id: "demo-docs".into(),
                    label: "文档检索服务".into(),
                    url: "https://docs.example.invalid/mcp".into(),
                },
            ],
            in_flight: Vec::new(),
            recent_requests: vec![
                TrayRequestItem {
                    request_id: "demo-req-1".into(),
                    time_label: "14:32:18".into(),
                    target: "model-alpha-pro".into(),
                    agent_label: "Alpha CLI".into(),
                    latency_label: "1.4 s".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("3.42K Token".into()),
                    tool_call_count: 2,
                },
                TrayRequestItem {
                    request_id: "demo-req-2".into(),
                    time_label: "14:31:05".into(),
                    target: "model-beta-coder".into(),
                    agent_label: "Beta CLI".into(),
                    latency_label: "680 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("1.85K Token".into()),
                    tool_call_count: 0,
                },
                TrayRequestItem {
                    request_id: "demo-req-3".into(),
                    time_label: "14:29:44".into(),
                    target: "model-gamma-fast".into(),
                    agent_label: "Gamma CLI".into(),
                    latency_label: "512 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("940 Token".into()),
                    tool_call_count: 1,
                },
                TrayRequestItem {
                    request_id: "demo-req-4".into(),
                    time_label: "14:27:19".into(),
                    target: "model-alpha-max".into(),
                    agent_label: "Alpha CLI".into(),
                    latency_label: "2.1 s".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("4.60K Token".into()),
                    tool_call_count: 3,
                },
                TrayRequestItem {
                    request_id: "demo-req-5".into(),
                    time_label: "14:24:02".into(),
                    target: "model-delta-reason".into(),
                    agent_label: "Gamma CLI".into(),
                    latency_label: "890 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("1.12K Token".into()),
                    tool_call_count: 0,
                },
                TrayRequestItem {
                    request_id: "demo-req-6".into(),
                    time_label: "14:20:33".into(),
                    target: "model-beta-coder".into(),
                    agent_label: "Beta CLI".into(),
                    latency_label: "430 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("620 Token".into()),
                    tool_call_count: 0,
                },
            ],
            usage_available: true,
            skills_count: 5,
            last_synced_secs: Some(zenpie_x::now_unix_secs()),
        }
    }
}

/// Pure-data native right-click tray menu entry (everyday Chinese copy, separator above Quit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayMenuItem {
    /// Clickable menu item with stable ID, everyday Chinese label, and enabled flag.
    Action {
        /// Menu item ID (`MENU_ID_*`).
        id: &'static str,
        /// User-facing label.
        label: String,
        /// Whether the item can currently be activated.
        enabled: bool,
    },
    /// Visual divider preventing accidental mis-clicks.
    Separator,
}

/// Pure model of the native right-click tray menu for deterministic unit testing and UI sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuModel {
    /// Ordered entries from top to bottom.
    pub items: Vec<TrayMenuItem>,
}

impl TrayMenuModel {
    /// Build the everyday Chinese frosted right-click quick menu from the latest tray summary.
    pub fn from_summary(
        summary: &TrayStatusSummary,
        gateway_busy: bool,
        checking_updates: bool,
    ) -> Self {
        Self {
            items: vec![
                TrayMenuItem::Action {
                    id: MENU_ID_OPEN,
                    label: "打开 ZenPie 主窗口".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_GATEWAY,
                    label: tray_gateway_menu_label(summary, gateway_busy),
                    enabled: !gateway_busy,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_COPY_ADDR,
                    label: "复制服务地址".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_UPDATE,
                    label: tray_update_menu_label(summary, checking_updates),
                    enabled: !checking_updates,
                },
                TrayMenuItem::Separator,
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_UI,
                    label: "仅退出界面（保持本地服务运行）".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_ALL,
                    label: "全部退出（含本地服务）".into(),
                    enabled: true,
                },
            ],
        }
    }

    /// Build the CPUI right-click quick menu model directly from the live [`TraySnapshot`],
    /// matching [`crate::tray_popover::TrayMenuView`] item for item with zero abstract labels.
    pub fn from_snapshot(snap: &TraySnapshot) -> Self {
        let update_busy = snap.update_phase.is_busy();
        Self {
            items: vec![
                TrayMenuItem::Action {
                    id: MENU_ID_OPEN,
                    label: "打开 ZenPie 主窗口".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_GATEWAY,
                    label: tray_gateway_menu_label(&snap.summary, snap.gateway_busy),
                    enabled: !snap.gateway_busy,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_COPY_ADDR,
                    label: "复制服务地址".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_UPDATE,
                    label: tray_update_phase_label(&snap.summary, &snap.update_phase),
                    enabled: !update_busy,
                },
                TrayMenuItem::Separator,
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_UI,
                    label: "仅退出界面（保持本地服务运行）".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_ALL,
                    label: "全部退出（含本地服务）".into(),
                    enabled: true,
                },
            ],
        }
    }
}

fn strip_leading_v(ver: &str) -> &str {
    ver.trim().trim_start_matches('v')
}

/// Extract `:port` suffix from a gateway listen address (defaults to `:3625`).
pub fn format_port_label(addr: &str) -> String {
    addr.trim()
        .rsplit_once(':')
        .filter(|(_, port)| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()))
        .map(|(_, port)| format!(":{port}"))
        .unwrap_or_else(|| format!(":{}", zenpie_api::DEFAULT_INFERENCE_PORT))
}

/// Normalize gateway listen address into a copyable `http://...` URL.
pub fn format_endpoint_url(addr: &str) -> String {
    crate::federation::normalize_http_url(addr)
}

/// Format the native tray menu label for the local gateway status / toggle item.
pub fn tray_gateway_menu_label(summary: &TrayStatusSummary, gateway_busy: bool) -> String {
    if gateway_busy {
        if summary.gateway_running {
            "正在暂停服务…".into()
        } else {
            "正在启动服务…".into()
        }
    } else if summary.gateway_running {
        "服务运行中".into()
    } else {
        "服务已暂停（点击启动）".into()
    }
}

/// Format the native tray menu label for the update check item.
pub fn tray_update_menu_label(summary: &TrayStatusSummary, checking: bool) -> String {
    if checking {
        "正在检查更新…".into()
    } else if let Some(ver) = summary.update_version.as_deref() {
        format!("有新版本 v{}", strip_leading_v(ver))
    } else {
        "检查更新".into()
    }
}

/// Format the live everyday-Chinese label for the direct-update button in the right-click tray
/// quick menu and mini popover Gateway tab.
pub fn tray_update_phase_label(summary: &TrayStatusSummary, phase: &TrayUpdatePhase) -> String {
    match phase {
        TrayUpdatePhase::Checking => "正在检查更新…".into(),
        TrayUpdatePhase::Downloading { version } => {
            format!("正在下载 v{}…", strip_leading_v(version))
        }
        TrayUpdatePhase::Applying { version } => {
            format!("正在重启更新 v{}…", strip_leading_v(version))
        }
        TrayUpdatePhase::Ready { version } => {
            format!("立即重启更新 v{}", strip_leading_v(version))
        }
        TrayUpdatePhase::Failed(_) => match summary.update_version.as_deref() {
            Some(ver) => format!("重试更新 v{}", strip_leading_v(ver)),
            None => "更新失败（点击重试）".into(),
        },
        TrayUpdatePhase::Idle => match summary.update_version.as_deref() {
            Some(ver) => format!("立即更新 v{}", strip_leading_v(ver)),
            None => "检查并更新".into(),
        },
    }
}

/// Format the concise right-side action hint shown on the mini popover Gateway update row.
pub fn tray_update_action_hint(
    summary: &TrayStatusSummary,
    phase: &TrayUpdatePhase,
) -> &'static str {
    match phase {
        TrayUpdatePhase::Checking
        | TrayUpdatePhase::Downloading { .. }
        | TrayUpdatePhase::Applying { .. } => "进行中…",
        TrayUpdatePhase::Ready { .. } => "立即重启",
        TrayUpdatePhase::Failed(_) => "重试",
        TrayUpdatePhase::Idle => {
            if summary.update_version.is_some() {
                "直接更新"
            } else {
                "立即更新"
            }
        }
    }
}

/// Format a concise tray notice summarizing safe ADR-0013 plugin updates executed when the
/// desktop binary itself is already up to date.
pub fn format_tray_plugin_update_notice(outcome: &BatchUpdateOutcome) -> String {
    let applied = outcome.applied.iter().filter(|r| r.applied).count();
    let review = outcome.needs_individual_review.len();
    let failed = outcome.failed.len();
    match (applied, review, failed) {
        (0, 0, 0) => "应用与插件均已是最新版本".into(),
        (a, 0, 0) => format!("应用已是最新；已自动更新 {a} 个常规插件"),
        (0, r, 0) => format!("应用已是最新；{r} 个插件更新需在主窗口确认权限"),
        (a, r, 0) => format!("应用已是最新；已更新 {a} 个插件，另有 {r} 个需在主窗口确认权限"),
        (0, 0, f) => format!("应用已是最新；{f} 个插件更新检查失败"),
        (a, r, f) => format!("应用已是最新；已更新 {a} 个插件，{r} 个需确认，{f} 个失败"),
    }
}

/// Format concise multi-line tray icon hover tooltip text.
pub fn tray_tooltip(summary: &TrayStatusSummary) -> String {
    let head = if summary.gateway_running {
        "ZenPie · 运行中".to_string()
    } else {
        "ZenPie · 已暂停".into()
    };
    let mut parts = Vec::new();
    if summary.today_requests > 0 {
        parts.push(format!("今日 {} 次请求", summary.today_requests));
    }
    if summary.today_tokens > 0 {
        parts.push(format!(
            "{} Token",
            format_compact_tokens(summary.today_tokens)
        ));
    }
    if summary.active_agents > 0 {
        parts.push(format!("{} 个 AI 工具", summary.active_agents));
    }
    if let Some(ver) = summary.update_version.as_deref() {
        parts.push(format!("有新版本 v{}", strip_leading_v(ver)));
    }
    if parts.is_empty() {
        head
    } else {
        format!("{head}\n{}", parts.join(" · "))
    }
}

/// Format token counts compactly (`842`, `12.4K`, `1.85M`, `1.2B`), delegating to the
/// unified integer formatter in `ui::usage::format_token_count` for clean boundary carry.
pub fn format_compact_tokens(tokens: u64) -> String {
    crate::ui::format_token_count(tokens)
}

/// Format uptime duration in plain everyday Chinese.
pub fn format_uptime_cn(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} 秒")
    } else if secs < 3600 {
        format!("{} 分钟", secs / 60)
    } else if secs < 86_400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 {
            format!("{h} 小时")
        } else {
            format!("{h} 小时 {m} 分")
        }
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        format!("{d} 天 {h} 小时")
    }
}

/// Aggregate today's request count, total tokens, and average inference latency from traces.
pub fn aggregate_today_usage(traces: &[RequestTrace], now_unix_ms: u64) -> (u64, u64, Option<u64>) {
    let day_start_ms =
        zenpie_x::local_time::local_day_start_unix_secs(now_unix_ms / 1_000).saturating_mul(1_000);
    let mut requests = 0u64;
    let mut tokens = 0u64;
    let mut inference_count = 0u64;
    let mut latency_sum = 0u64;

    for t in traces {
        if !t.via.is_empty() {
            continue;
        }
        if t.started_at_ms < day_start_ms {
            continue;
        }
        requests = requests.saturating_add(1);
        tokens = tokens
            .saturating_add(t.input_tokens.unwrap_or(0))
            .saturating_add(t.output_tokens.unwrap_or(0));
        if t.kind != "mcp" {
            inference_count = inference_count.saturating_add(1);
            latency_sum = latency_sum.saturating_add(t.total_ms);
        }
    }

    let avg_latency = latency_sum.checked_div(inference_count);
    (requests, tokens, avg_latency)
}

// ---------------------------------------------------------------- Shared live snapshot store

/// Thread-safe handle to the live tray snapshot shared across tray menu, popover, and sync worker.
#[derive(Clone)]
pub struct TrayStore {
    inner: Arc<RwLock<TraySnapshot>>,
    revision: Arc<AtomicU64>,
}

impl std::fmt::Debug for TrayStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayStore")
            .field("revision", &self.revision())
            .finish()
    }
}

impl TrayStore {
    /// Create a store initialized with `initial`.
    pub fn new(initial: TraySnapshot) -> Self {
        Self {
            inner: Arc::new(RwLock::new(initial)),
            revision: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Monotonically increasing revision bumped on every mutation.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Inspect the shared snapshot under a read lock without cloning it.
    pub fn read<R>(&self, inspect: impl FnOnce(&TraySnapshot) -> R) -> R {
        match self.inner.read() {
            Ok(guard) => inspect(&guard),
            Err(poisoned) => inspect(&poisoned.into_inner()),
        }
    }

    /// Clone a point-in-time snapshot without blocking writers.
    pub fn snapshot(&self) -> TraySnapshot {
        self.read(Clone::clone)
    }

    /// Mutate the shared snapshot atomically and bump revision.
    pub fn update(&self, mutate: impl FnOnce(&mut TraySnapshot)) -> u64 {
        if let Ok(mut guard) = self.inner.write() {
            mutate(&mut guard);
        }
        self.revision
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1)
    }
}
