//! Cross-platform System Tray state, popover anchor math, close-to-tray policy,
//! native right-click menu model, and lightweight background live sync.
//!
//! This module stays 100% safe Rust inside the `#![forbid(unsafe_code)]` `desktop`
//! library crate. Platform-specific Win32 cursor/monitor/DPI and borderless popup
//! FFI lives in `crates/desktop/src/main.rs` and registers via [`register_anchor_probe`]
//! and [`register_popup_window_configurator`].

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    McpServerInfo, ProviderQuotaResponse, ProviderQuotaStatus, RequestTrace, RouterConfigDto,
    Status as GatewayStatus,
};
use zenpie_client::AdminClient;
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;
use zenpie_x::ota::UpdateState;

use crate::agent_sync::load_agent_sync_policies;
use crate::daemonctl::{ADMIN_KEY_FILE, DaemonCtl, DaemonOptions};
use crate::shell::PageId;
use crate::updater::DesktopUpdater;

/// Fixed width of the Google Material 3 frosted mini popover window (logical pixels).
pub const POPOVER_WIDTH: f32 = 440.0;
/// Minimum adaptive height of the mini popover window (logical pixels).
pub const POPOVER_MIN_HEIGHT: f32 = 340.0;
/// Default balanced height of the mini popover window (logical pixels).
pub const POPOVER_DEFAULT_HEIGHT: f32 = 424.0;
/// Maximum adaptive height of the mini popover window (logical pixels).
pub const POPOVER_MAX_HEIGHT: f32 = 500.0;
/// Fixed width of the GPUI-rendered Google Material 3 frosted right-click quick menu (logical pixels).
pub const QUICK_MENU_WIDTH: f32 = 248.0;
/// Minimum height of the frosted right-click quick menu (logical pixels).
pub const QUICK_MENU_MIN_HEIGHT: f32 = 220.0;
/// Maximum height of the frosted right-click quick menu (logical pixels).
pub const QUICK_MENU_MAX_HEIGHT: f32 = 340.0;
/// Gap between the tray icon / taskbar edge and the popup border (`6px`, Magpie pattern).
pub const POPOVER_EDGE_GAP: f32 = 6.0;
/// Safe breathing margin from screen edges so popups never clip off-screen.
pub const POPOVER_SCREEN_MARGIN: f32 = 8.0;

/// Quick menu item ID: open/focus the main ZenPie window.
pub const MENU_ID_OPEN: &str = "zenpie.tray.open";
/// Quick menu item ID: local gateway status / pause-resume toggle.
pub const MENU_ID_GATEWAY: &str = "zenpie.tray.gateway";
/// Quick menu item ID: copy local inference endpoint URL.
pub const MENU_ID_COPY_ADDR: &str = "zenpie.tray.copy_addr";
/// Quick menu item ID: check for updates (or view available version).
pub const MENU_ID_UPDATE: &str = "zenpie.tray.update";
/// Quick menu item ID: quit desktop UI only while keeping `zenpied` running.
pub const MENU_ID_QUIT_UI: &str = "zenpie.tray.quit_ui";
/// Quick menu item ID: stop local `zenpied` and quit desktop UI completely.
pub const MENU_ID_QUIT_ALL: &str = "zenpie.tray.quit_all";

const MILLIS_PER_DAY: u64 = 86_400_000;

/// Axis-aligned rectangle in GPUI logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    /// Left X coordinate.
    pub x: f32,
    /// Top Y coordinate.
    pub y: f32,
    /// Width in logical pixels.
    pub width: f32,
    /// Height in logical pixels.
    pub height: f32,
}

impl RectF {
    /// Construct a new logical rectangle.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge (`x + width`).
    pub fn right(self) -> f32 {
        self.x + self.width.max(0.0)
    }

    /// Bottom edge (`y + height`).
    pub fn bottom(self) -> f32 {
        self.y + self.height.max(0.0)
    }

    /// Horizontal center.
    pub fn center_x(self) -> f32 {
        self.x + self.width.max(0.0) * 0.5
    }

    /// Vertical center.
    pub fn center_y(self) -> f32 {
        self.y + self.height.max(0.0) * 0.5
    }

    /// Returns `true` when width and height are both positive and finite.
    pub fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

/// Screen edge adjacent to the system tray (determines edge-aware button placement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopoverAnchorEdge {
    /// Top menu bar (macOS) or top-docked taskbar: `打开主窗口` sits in the top header.
    Top,
    /// Bottom taskbar (Windows default): `打开主窗口` sits in the bottom footer next to `退出`.
    Bottom,
}

/// Edge-aware placement for the `打开主窗口` action inside the mini popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenButtonPlacement {
    /// Place `打开主窗口` in the compact top header (macOS top menu bar).
    Header,
    /// Place `打开主窗口` in the bottom footer next to `退出` (Windows bottom taskbar).
    Footer,
}

/// Map tray anchor edge to edge-aware `打开主窗口` placement so the cursor stays near the tray.
pub const fn open_button_placement(edge: PopoverAnchorEdge) -> OpenButtonPlacement {
    match edge {
        PopoverAnchorEdge::Top => OpenButtonPlacement::Header,
        PopoverAnchorEdge::Bottom => OpenButtonPlacement::Footer,
    }
}

/// Resolved tray icon anchor and containing monitor work area in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrayAnchor {
    /// Tray icon (or cursor fallback) bounding rect in logical display coordinates.
    pub anchor_rect: RectF,
    /// Usable monitor work area excluding taskbar/dock/menubar, in logical coordinates.
    pub work_area: RectF,
    /// Which edge the tray occupies relative to the monitor.
    pub edge: PopoverAnchorEdge,
    /// Optional platform display handle (`HMONITOR` cast on Windows) for exact GPUI display pinning.
    pub display_id_raw: Option<u64>,
}

/// Final clamped popover window geometry and anchor edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopoverPlacement {
    /// Clamped logical bounds (`440px` wide × `340..500px` height when space permits).
    pub bounds: RectF,
    /// Resolved edge used for edge-aware header/footer layout.
    pub edge: PopoverAnchorEdge,
}

/// Infer whether the tray anchor sits on the top or bottom half of the display work area.
pub fn infer_anchor_edge(
    anchor_rect: RectF,
    work_area: RectF,
    default_top: bool,
) -> PopoverAnchorEdge {
    if !work_area.is_valid() {
        return if default_top {
            PopoverAnchorEdge::Top
        } else {
            PopoverAnchorEdge::Bottom
        };
    }
    let cy = if anchor_rect.is_valid() {
        anchor_rect.center_y()
    } else if anchor_rect.y.is_finite() {
        anchor_rect.y
    } else {
        return if default_top {
            PopoverAnchorEdge::Top
        } else {
            PopoverAnchorEdge::Bottom
        };
    };
    if cy <= work_area.y + work_area.height * 0.5 {
        PopoverAnchorEdge::Top
    } else {
        PopoverAnchorEdge::Bottom
    }
}

/// Compute clamped logical popup bounds anchored `6px` away from the tray icon / cursor rect.
///
/// Guarantees the popup stays strictly inside `anchor.work_area` across single-display,
/// negative-coordinate secondary displays, top menubar, bottom taskbar, and narrow screens.
pub fn compute_anchored_popup_placement(
    anchor: &TrayAnchor,
    desired_width: f32,
    desired_height: f32,
    min_height: f32,
    max_height: f32,
) -> PopoverPlacement {
    let work = if anchor.work_area.is_valid() {
        anchor.work_area
    } else {
        RectF::new(0.0, 0.0, 1440.0, 900.0)
    };

    let min_w = desired_width.min(220.0);
    let avail_w = (work.width - POPOVER_SCREEN_MARGIN * 2.0).max(min_w);
    let width = desired_width.min(avail_w).min(work.width.max(1.0));

    let clamped_desired_h = desired_height.clamp(min_height, max_height);
    let max_fit_h = (work.height - POPOVER_EDGE_GAP - POPOVER_SCREEN_MARGIN).max(180.0);
    let height = clamped_desired_h.min(max_fit_h).min(work.height.max(1.0));

    let raw_x = if anchor.anchor_rect.x.is_finite() {
        anchor.anchor_rect.center_x() - width * 0.5
    } else {
        work.right() - width - POPOVER_SCREEN_MARGIN
    };

    let min_x = work.x + POPOVER_SCREEN_MARGIN;
    let max_x = work.right() - POPOVER_SCREEN_MARGIN - width;
    let x = if max_x >= min_x {
        raw_x.clamp(min_x, max_x)
    } else {
        work.x + ((work.width - width) * 0.5).max(0.0)
    };

    let y = match anchor.edge {
        PopoverAnchorEdge::Bottom => {
            let max_y = work.bottom() - POPOVER_EDGE_GAP - height;
            let min_y = work.y + POPOVER_SCREEN_MARGIN;
            let preferred = if anchor.anchor_rect.y.is_finite() {
                (anchor.anchor_rect.y - POPOVER_EDGE_GAP - height).min(max_y)
            } else {
                max_y
            };
            if max_y >= min_y {
                preferred.clamp(min_y, max_y)
            } else {
                work.y.max(work.bottom() - height)
            }
        }
        PopoverAnchorEdge::Top => {
            let min_y = work.y + POPOVER_EDGE_GAP;
            let max_y = work.bottom() - POPOVER_SCREEN_MARGIN - height;
            let preferred = if anchor.anchor_rect.y.is_finite() {
                (anchor.anchor_rect.bottom() + POPOVER_EDGE_GAP).max(min_y)
            } else {
                min_y
            };
            if max_y >= min_y {
                preferred.clamp(min_y, max_y)
            } else {
                work.y
            }
        }
    };

    PopoverPlacement {
        bounds: RectF::new(x, y, width, height),
        edge: anchor.edge,
    }
}

/// Compute clamped logical bounds for the `440px` frosted mini popover (`340..=500px` tall).
pub fn compute_popover_placement(anchor: &TrayAnchor, desired_height: f32) -> PopoverPlacement {
    compute_anchored_popup_placement(
        anchor,
        POPOVER_WIDTH,
        desired_height,
        POPOVER_MIN_HEIGHT,
        POPOVER_MAX_HEIGHT,
    )
}

/// Compute clamped logical bounds for the `248px` GPUI-rendered frosted right-click quick menu.
pub fn compute_quick_menu_placement(anchor: &TrayAnchor, desired_height: f32) -> PopoverPlacement {
    compute_anchored_popup_placement(
        anchor,
        QUICK_MENU_WIDTH,
        desired_height,
        QUICK_MENU_MIN_HEIGHT,
        QUICK_MENU_MAX_HEIGHT,
    )
}

/// Platform anchor probe hook registered by `main.rs` (Win32 `GetCursorPos` + `MonitorFromPoint`
/// + `GetMonitorInfoW` + `GetDpiForMonitor` on Windows; display clamping on macOS).
pub type AnchorProbe = fn(Option<(f64, f64, f64, f64)>) -> Option<TrayAnchor>;

static ANCHOR_PROBE: RwLock<Option<AnchorProbe>> = RwLock::new(None);

/// Register the platform tray anchor resolver (called once at startup in `main.rs`).
pub fn register_anchor_probe(probe: AnchorProbe) {
    if let Ok(mut guard) = ANCHOR_PROBE.write() {
        *guard = Some(probe);
    }
}

/// Resolve a tray click/icon rect `(x, y, w, h)` in physical coordinates into a logical [`TrayAnchor`].
pub fn resolve_anchor(raw_physical_rect: Option<(f64, f64, f64, f64)>) -> Option<TrayAnchor> {
    ANCHOR_PROBE
        .read()
        .ok()
        .and_then(|g| *g)
        .and_then(|probe| probe(raw_physical_rect))
}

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

/// Returns `true` when an HWND's `GWL_EXSTYLE` matches GPUI's `WindowKind::PopUp` signature
/// (`WS_EX_TOOLWINDOW | WS_EX_TOPMOST`), distinguishing tray popups from the main window.
pub const fn is_gpui_popup_ex_style(ex_style: u32) -> bool {
    let required = WIN32_WS_EX_TOOLWINDOW | WIN32_WS_EX_TOPMOST;
    (ex_style & required) == required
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

/// Platform tray popup window configurator hook registered by `main.rs` on Windows.
pub type PopupWindowConfigurator = fn();

static POPUP_WINDOW_CONFIGURATOR: RwLock<Option<PopupWindowConfigurator>> = RwLock::new(None);

/// Register the platform tray popup window style configurator (called once at startup in `main.rs`).
pub fn register_popup_window_configurator(configurator: PopupWindowConfigurator) {
    if let Ok(mut guard) = POPUP_WINDOW_CONFIGURATOR.write() {
        *guard = Some(configurator);
    }
}

/// Apply the registered platform popup window style hook, if any (no-op on macOS/Linux/tests).
pub fn configure_popup_window() {
    if let Ok(guard) = POPUP_WINDOW_CONFIGURATOR.read()
        && let Some(configurator) = *guard
    {
        configurator();
    }
}

// ---------------------------------------------------------------- Close-to-tray decision

/// Outcome of intercepting main-window close (`window.on_window_should_close`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Hide the main window to the system tray and keep `zenpied` + SSE alive.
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

/// Decide whether an OS reopen event should restore the main window.
///
/// macOS can emit `applicationShouldHandleReopen` while a status-item click is opening the tray
/// popover. Suppress only that adjacent reopen event; a later Dock reopen still opens the main window.
pub fn should_show_main_on_reopen(last_tray_click_elapsed: Option<Duration>) -> bool {
    last_tray_click_elapsed.is_none_or(|elapsed| elapsed >= TRAY_CLICK_REOPEN_SUPPRESSION)
}

// ---------------------------------------------------------------- Tray events, summary & menu

/// Scope controlling whether local `zenpied` is kept running or stopped when exiting desktop UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitScope {
    /// Exit desktop UI only and detach cleanly so `zenpied` keeps serving AI tools in background.
    UiOnly,
    /// Stop local `zenpied` (whether desktop-spawned or attached) and then exit desktop UI.
    All,
    /// Default window-close/OS-quit behavior: stop `zenpied` only if desktop spawned it, else detach.
    OwnedOnly,
}

impl QuitScope {
    /// Pure helper deciding whether `zenpied` should be stopped given whether desktop spawned it.
    pub const fn should_stop_daemon(self, owned_daemon: bool) -> bool {
        match self {
            Self::UiOnly => false,
            Self::All => true,
            Self::OwnedOnly => owned_daemon,
        }
    }
}

/// High-level events emitted by the system tray icon, GPUI quick menu, or mini popover.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayEvent {
    /// Toggle the `440px` frosted mini popover anchored near the tray icon (left-click).
    TogglePopover(Option<TrayAnchor>),
    /// Toggle the `248px` GPUI-rendered frosted quick menu anchored near the tray icon (right-click).
    ToggleQuickMenu(Option<TrayAnchor>),
    /// Open and focus the main ZenPie window (optionally targeting a page).
    OpenMainWindow(Option<PageId>),
    /// Pause or resume the local `zenpied` service.
    ToggleGateway,
    /// Trigger an immediate update check (respecting network proxy config).
    CheckUpdates,
    /// Trigger an on-demand provider quota refresh from the mini popover `用量` tab.
    RefreshQuotas,
    /// Request an immediate lightweight snapshot refresh.
    RefreshNow,
    /// Exit the desktop UI cleanly while leaving local `zenpied` running in the background.
    QuitUiOnly,
    /// Stop the local `zenpied` service (spawned or attached) and exit ZenPie completely.
    QuitAll,
}

/// Compact runtime summary displayed in the tray tooltip, native menu, and mini popover header/footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayStatusSummary {
    /// Whether the local `zenpied` service is currently reachable and healthy.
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

/// Compact AI tool row rendered in the mini popover `AI 工具` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayAgentItem {
    /// Agent plugin ID (e.g. `"agent-claude"`).
    pub id: String,
    /// Friendly display name (e.g. `"Claude Code"`).
    pub name: String,
    /// Effective active model name (agent-specific override or gateway default route).
    pub active_model: String,
    /// Short provider label (e.g. `"Anthropic"`, `"OpenAI"`, `"本地默认"`).
    pub provider_badge: String,
    /// Whether this tool has already been synced with ZenPie.
    pub synced: bool,
    /// Ownership mode label (`合并共管` / `全权接管` / `私有保留`).
    pub mode_label: String,
}

/// Compact provider quota progress row rendered in the mini popover `用量` tab.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayQuotaItem {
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

/// Compact MCP server summary rendered in the mini popover `工具与技能` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMcpItem {
    /// Server ID.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Endpoint URL.
    pub url: String,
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
    /// Whether an update check is currently running.
    pub checking_updates: bool,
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
            status_notice: None,
            agents: Vec::new(),
            quotas: Vec::new(),
            quotas_loading: false,
            mcp_servers: Vec::new(),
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
            status_notice: None,
            agents: vec![
                TrayAgentItem {
                    id: "agent-claude".into(),
                    name: "Claude Code".into(),
                    active_model: "claude-sonnet-4".into(),
                    provider_badge: "Anthropic".into(),
                    synced: true,
                    mode_label: "合并共管".into(),
                },
                TrayAgentItem {
                    id: "agent-codex".into(),
                    name: "Codex".into(),
                    active_model: "gpt-5.2-codex".into(),
                    provider_badge: "OpenAI".into(),
                    synced: true,
                    mode_label: "合并共管".into(),
                },
                TrayAgentItem {
                    id: "agent-opencode".into(),
                    name: "OpenCode".into(),
                    active_model: "gemini-2.5-pro".into(),
                    provider_badge: "Google".into(),
                    synced: true,
                    mode_label: "合并共管".into(),
                },
            ],
            quotas: vec![
                TrayQuotaItem {
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    used_pct: Some(34.0),
                    remaining_text: "剩余 66%".into(),
                    reset_hint: Some("5 小时窗口".into()),
                    healthy: true,
                },
                TrayQuotaItem {
                    provider_id: "openai".into(),
                    label: "OpenAI".into(),
                    used_pct: Some(18.0),
                    remaining_text: "剩余 82%".into(),
                    reset_hint: Some("今日配额".into()),
                    healthy: true,
                },
            ],
            quotas_loading: false,
            mcp_servers: vec![
                TrayMcpItem {
                    id: "context7".into(),
                    label: "Context7 文档检索".into(),
                    url: "https://mcp.context7.com/mcp".into(),
                },
                TrayMcpItem {
                    id: "web-search".into(),
                    label: "内置联网搜索".into(),
                    url: "http://127.0.0.1:3625/mcp".into(),
                },
            ],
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
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return format!("http://127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT);
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

/// Format the native tray menu label for the local gateway status / toggle item.
pub fn tray_gateway_menu_label(summary: &TrayStatusSummary, gateway_busy: bool) -> String {
    let port = format_port_label(&summary.gateway_addr);
    if gateway_busy {
        if summary.gateway_running {
            format!("正在暂停本地服务 ({port})…")
        } else {
            "正在启动本地服务…".into()
        }
    } else if summary.gateway_running {
        format!("本地服务运行中 ({port})")
    } else {
        "本地服务已暂停（点击启动）".into()
    }
}

/// Format the native tray menu label for the update check item.
pub fn tray_update_menu_label(summary: &TrayStatusSummary, checking: bool) -> String {
    if checking {
        "正在检查更新…".into()
    } else if let Some(ver) = summary.update_version.as_deref() {
        let clean = ver.trim().trim_start_matches('v');
        format!("有新版本 v{clean}")
    } else {
        "检查更新".into()
    }
}

/// Format concise multi-line tray icon hover tooltip text.
pub fn tray_tooltip(summary: &TrayStatusSummary) -> String {
    let port = format_port_label(&summary.gateway_addr);
    let head = if summary.gateway_running {
        format!("ZenPie · 本地服务运行中 ({port})")
    } else {
        "ZenPie · 本地服务已暂停".into()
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
        let clean = ver.trim().trim_start_matches('v');
        parts.push(format!("有新版本 v{clean}"));
    }
    if parts.is_empty() {
        head
    } else {
        format!("{head}\n{}", parts.join(" · "))
    }
}

/// Format token counts compactly (`842`, `12.4K`, `1.85M`).
pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.2}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 10_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else if tokens >= 1_000 {
        format!("{:.2}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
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
    let day_start_ms = now_unix_ms - (now_unix_ms % MILLIS_PER_DAY);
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

    /// Clone a point-in-time snapshot without blocking writers.
    pub fn snapshot(&self) -> TraySnapshot {
        self.inner.read().map(|g| g.clone()).unwrap_or_default()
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

// ---------------------------------------------------------------- Background live sync worker

/// Commands accepted by the background tray sync worker.
#[derive(Debug)]
enum SyncCommand {
    RefreshAll,
    RefreshQuotas,
    ToggleGateway,
    CheckUpdates,
    SetIdle(bool),
    GracefulShutdown {
        scope: QuitScope,
        reply: oneshot::Sender<()>,
    },
}

/// Control handle for the lightweight background tray sync worker.
pub struct TraySyncHandle {
    tx: UnboundedSender<SyncCommand>,
}

impl std::fmt::Debug for TraySyncHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraySyncHandle").finish_non_exhaustive()
    }
}

impl TraySyncHandle {
    /// Request an immediate lightweight refresh of gateway status, agents, and usage.
    pub fn refresh_all(&self) {
        let _ = self.tx.send(SyncCommand::RefreshAll);
    }

    /// Request an on-demand provider quota refresh.
    pub fn refresh_quotas(&self) {
        let _ = self.tx.send(SyncCommand::RefreshQuotas);
    }

    /// Pause a running local gateway or start a paused one.
    pub fn toggle_gateway(&self) {
        let _ = self.tx.send(SyncCommand::ToggleGateway);
    }

    /// Trigger a manual OTA update check.
    pub fn check_updates(&self) {
        let _ = self.tx.send(SyncCommand::CheckUpdates);
    }

    /// Notify the sync worker whether the desktop app has entered or exited pure tray-idle mode
    /// (zero windows open). In idle mode heavy caches (`LocalHost`) are dropped and SSE pulls
    /// are throttled to minimize background RAM and wakeups.
    pub fn set_idle(&self, idle: bool) {
        let _ = self.tx.send(SyncCommand::SetIdle(idle));
    }

    /// Gracefully finish the sync worker for app quit according to [`QuitScope`].
    ///
    /// - [`QuitScope::UiOnly`]: detaches immediately without stopping `zenpied`.
    /// - [`QuitScope::All`]: stops local `zenpied` (spawned or attached) cleanly before returning.
    /// - [`QuitScope::OwnedOnly`]: stops `zenpied` only if desktop spawned it.
    pub fn shutdown_for_quit(&self, scope: QuitScope, timeout: Duration) {
        let (reply_tx, mut reply_rx) = oneshot::channel();
        if self
            .tx
            .send(SyncCommand::GracefulShutdown {
                scope,
                reply: reply_tx,
            })
            .is_err()
        {
            return;
        }
        let started = std::time::Instant::now();
        while started.elapsed() < timeout {
            if reply_rx.try_recv().is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[derive(Debug, Deserialize)]
struct StoredAdminKey {
    secret: String,
}

async fn probe_local_admin(dirs: &Dirs) -> Option<(AdminClient, String)> {
    let ep = Endpoint::for_runtime(&dirs.runtime);
    let raw = zenpie_x::ipc::call(&ep, br#"{"cmd":"status"}"#)
        .await
        .ok()?;
    let val: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let ok = val.get("ok")?;
    let admin_addr = ok.get("admin_addr")?.as_str()?;
    let inference_addr = ok
        .get("inference_addr")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("127.0.0.1:3625")
        .to_string();
    let key_bytes = std::fs::read(dirs.data.join(ADMIN_KEY_FILE)).ok()?;
    let key: StoredAdminKey = serde_json::from_slice(&key_bytes).ok()?;
    let client = AdminClient::new(format!("http://{admin_addr}"), &key.secret).ok()?;
    Some((client, inference_addr))
}

fn provider_badge_for_model(model: &str, router: Option<&RouterConfigDto>) -> String {
    if let Some(cfg) = router {
        if let Some(route) = cfg.routes.iter().find(|r| r.name == model)
            && let Some(first) = route.candidates.first()
            && let Some(prov) = first.provider.as_deref()
        {
            return pretty_provider_name(prov);
        }
        if let Some(alias_target) = cfg.aliases.get(model)
            && let Some(route) = cfg.routes.iter().find(|r| &r.name == alias_target)
            && let Some(first) = route.candidates.first()
            && let Some(prov) = first.provider.as_deref()
        {
            return pretty_provider_name(prov);
        }
    }
    if let Some((prefix, _)) = model.split_once('/') {
        return pretty_provider_name(prefix);
    }
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude") {
        "Anthropic".into()
    } else if lower.contains("gpt")
        || lower.contains("o1")
        || lower.contains("o3")
        || lower.contains("codex")
    {
        "OpenAI".into()
    } else if lower.contains("gemini") {
        "Google".into()
    } else if lower.contains("deepseek") {
        "DeepSeek".into()
    } else {
        "本地路由".into()
    }
}

fn pretty_provider_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "Anthropic".into(),
        "openai" => "OpenAI".into(),
        "google" | "gemini" => "Google".into(),
        "deepseek" => "DeepSeek".into(),
        "openrouter" => "OpenRouter".into(),
        "github-copilot" | "copilot" => "Copilot".into(),
        "ollama" => "Ollama".into(),
        "" => "本地路由".into(),
        other => other.to_string(),
    }
}

fn build_agent_items(
    host: Option<&LocalHost>,
    config_dir: &Path,
    router: Option<&RouterConfigDto>,
) -> Vec<TrayAgentItem> {
    let policies = load_agent_sync_policies(config_dir);
    let default_route = router
        .and_then(|r| r.default_route.clone())
        .or_else(|| router.and_then(|r| r.routes.first().map(|rt| rt.name.clone())))
        .unwrap_or_else(|| "默认路由".into());

    let Some(host) = host else {
        return Vec::new();
    };
    let states = host.agent_sync_states();
    let mut rows = Vec::new();
    for p in host.plugins() {
        if !p.slots.iter().any(|s| s == "agent") {
            continue;
        }
        let policy = policies.get(&p.id).cloned().unwrap_or_default();
        let active_model = policy
            .default_model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| default_route.clone());
        let provider_badge = provider_badge_for_model(&active_model, router);
        let synced = states.contains_key(&p.id) || p.state == LocalState::Active;
        rows.push(TrayAgentItem {
            id: p.id,
            name: p.name,
            active_model,
            provider_badge,
            synced,
            mode_label: policy.mode.label().into(),
        });
    }
    rows.sort_by(|a, b| b.synced.cmp(&a.synced).then_with(|| a.name.cmp(&b.name)));
    rows
}

fn build_quota_items(resp: &ProviderQuotaResponse) -> Vec<TrayQuotaItem> {
    let mut items = Vec::new();
    for entry in &resp.entries {
        if entry.status != ProviderQuotaStatus::Ok {
            continue;
        }
        let Some(q) = &entry.quota else {
            continue;
        };
        let label = q
            .label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if entry.label.trim().is_empty() {
                    pretty_provider_name(&entry.provider_id)
                } else {
                    entry.label.clone()
                }
            });
        let primary_win = q
            .windows
            .iter()
            .find(|w| !w.aside)
            .or_else(|| q.windows.first());
        let used_pct = primary_win.and_then(|w| {
            w.usage_percent
                .or_else(|| match (w.used, w.limit) {
                    (Some(u), Some(l)) if l > 0.0 => Some((u / l) * 100.0),
                    _ => None,
                })
                .map(|pct| pct.clamp(0.0, 100.0) as f32)
        });
        let remaining_text = if let Some(pct) = used_pct {
            let rem = (100.0 - pct).clamp(0.0, 100.0).round() as u32;
            format!("剩余 {rem}%")
        } else if let Some(disp) = q.display.clone().filter(|s| !s.trim().is_empty()) {
            disp
        } else if let Some(bal) = q.balance {
            format!("{bal:.2}")
        } else {
            "正常".into()
        };
        let reset_hint = primary_win
            .map(|w| w.name.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| q.tier.clone().filter(|s| !s.trim().is_empty()));
        let healthy = q.healthy.unwrap_or(true) && q.warning.is_none();
        items.push(TrayQuotaItem {
            provider_id: entry.provider_id.clone(),
            label,
            used_pct,
            remaining_text,
            reset_hint,
            healthy,
        });
    }
    items
}

fn build_mcp_items(servers: Vec<McpServerInfo>) -> Vec<TrayMcpItem> {
    servers
        .into_iter()
        .map(|s| TrayMcpItem {
            label: if s.label.trim().is_empty() {
                s.id.clone()
            } else {
                s.label
            },
            id: s.id,
            url: s.url,
        })
        .collect()
}

fn count_local_skills(dirs: &Dirs) -> usize {
    let skills_dir = dirs.data.join("skills");
    let Ok(entries) = std::fs::read_dir(&skills_dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|ft| ft.is_dir() || ft.is_file())
                && !e.file_name().to_string_lossy().starts_with('.')
        })
        .count()
}

async fn pull_live_snapshot(
    admin: &AdminClient,
    fallback_addr: &str,
    dirs: &Dirs,
    host: Option<&LocalHost>,
    store: &TrayStore,
    notify: &dyn Fn(),
    lightweight_idle: bool,
) -> bool {
    let Ok(status): Result<GatewayStatus, _> = admin.status().await else {
        let mut changed = false;
        store.update(|snap| {
            if snap.summary.gateway_running || snap.uptime_secs != 0 {
                snap.summary.gateway_running = false;
                snap.uptime_secs = 0;
                changed = true;
            }
        });
        if changed {
            notify();
        }
        return false;
    };

    let traces = admin.requests(None, 400).await.unwrap_or_default();
    let (today_requests, today_tokens, avg_latency_ms) =
        aggregate_today_usage(&traces, zenpie_x::now_unix_ms());
    drop(traces);

    let gateway_addr = if status.inference_addr.trim().is_empty() {
        fallback_addr.to_string()
    } else {
        status.inference_addr.clone()
    };

    if lightweight_idle {
        let mut summary_changed = false;
        store.update(|snap| {
            let prev_summary = snap.summary.clone();
            snap.summary.gateway_running = true;
            snap.summary.gateway_addr = gateway_addr;
            snap.summary.today_requests = today_requests;
            snap.summary.today_tokens = today_tokens;
            snap.summary.avg_latency_ms = avg_latency_ms;
            snap.summary.mcp_enabled = status.mcp_enabled;
            snap.uptime_secs = status.uptime_secs;
            if !status.version.trim().is_empty() {
                snap.version = status.version.clone();
            }
            snap.last_synced_secs = Some(zenpie_x::now_unix_secs());
            summary_changed = snap.summary != prev_summary;
        });
        if summary_changed {
            notify();
        }
        return true;
    }

    let router = admin.router_config().await.ok();
    let mcp_servers = if status.mcp_enabled {
        admin
            .mcp_servers()
            .await
            .map(build_mcp_items)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let skills_enabled = match host {
        Some(h) if h.has_installed_skills_plugin() => h.active_skills_plugin().is_some(),
        Some(h) => status.skills_enabled || h.skills_enabled(),
        None => status.skills_enabled,
    };
    let skills_count = if skills_enabled {
        count_local_skills(dirs)
    } else {
        0
    };
    let agents = build_agent_items(host, &dirs.config, router.as_ref());
    let active_agents = agents.len();

    store.update(|snap| {
        snap.summary.gateway_running = true;
        snap.summary.gateway_addr = gateway_addr;
        snap.summary.active_agents = active_agents;
        snap.summary.today_requests = today_requests;
        snap.summary.today_tokens = today_tokens;
        snap.summary.avg_latency_ms = avg_latency_ms;
        snap.summary.mcp_enabled = status.mcp_enabled;
        snap.summary.skills_enabled = skills_enabled;
        snap.uptime_secs = status.uptime_secs;
        if !status.version.trim().is_empty() {
            snap.version = status.version.clone();
        }
        snap.agents = agents;
        snap.mcp_servers = mcp_servers;
        snap.skills_count = skills_count;
        snap.last_synced_secs = Some(zenpie_x::now_unix_secs());
    });
    notify();
    true
}

fn find_daemon_binary(dirs: &Dirs) -> Option<std::path::PathBuf> {
    if let Some(sibling) = DaemonCtl::sibling_binary() {
        return Some(sibling);
    }
    let canonical = crate::win_install::canonical_daemon_exe(dirs);
    if canonical.is_file() {
        return Some(canonical);
    }
    None
}

async fn stop_local_daemon_ipc(dirs: &Dirs) -> Result<(), String> {
    let ep = Endpoint::for_runtime(&dirs.runtime);
    let _ = zenpie_x::ipc::call(&ep, br#"{"cmd":"stop"}"#)
        .await
        .map_err(|e| format!("停止本地服务失败：{e}"))?;
    let started = tokio::time::Instant::now();
    while started.elapsed() < Duration::from_secs(6) {
        if zenpie_x::ipc::call(&ep, br#"{"cmd":"status"}"#)
            .await
            .is_err()
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    Ok(())
}

/// Spawn a lightweight background thread that keeps [`TrayStore`] live via gateway SSE even when
/// the main window is hidden to tray, and executes gateway pause/resume, quota refresh, OTA check,
/// and clean owned-daemon shutdown on Quit.
pub fn spawn_tray_sync_worker(
    store: TrayStore,
    dirs: Dirs,
    daemon_preexisting: bool,
    on_changed: Arc<dyn Fn() + Send + Sync>,
) -> TraySyncHandle {
    spawn_tray_sync_worker_with_options(store, dirs, daemon_preexisting, false, false, on_changed)
}

/// Spawn the background tray sync worker with explicit initial idle mode and optional
/// headless daemon startup (used when `--minimized` starts directly into tray-idle without
/// creating the main window or its `session` worker).
pub fn spawn_tray_sync_worker_with_options(
    store: TrayStore,
    dirs: Dirs,
    daemon_preexisting: bool,
    start_idle: bool,
    ensure_daemon_on_start: bool,
    on_changed: Arc<dyn Fn() + Send + Sync>,
) -> TraySyncHandle {
    let (tx, rx) = unbounded_channel::<SyncCommand>();
    let _ = std::thread::Builder::new()
        .name("zenpie-tray-sync".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(run_sync_loop(
                store,
                dirs,
                daemon_preexisting,
                start_idle,
                ensure_daemon_on_start,
                on_changed,
                rx,
            ));
            crate::tray_memory::collect_allocator_memory();
        });
    TraySyncHandle { tx }
}

async fn open_local_host_refreshed(dirs: &Dirs) -> Option<LocalHost> {
    let host = LocalHost::open_for_current_user_dirs(dirs.clone()).ok()?;
    let _ = host.refresh().await;
    Some(host)
}

async fn run_sync_loop(
    store: TrayStore,
    dirs: Dirs,
    daemon_preexisting: bool,
    start_idle: bool,
    ensure_daemon_on_start: bool,
    on_changed: Arc<dyn Fn() + Send + Sync>,
    mut rx: UnboundedReceiver<SyncCommand>,
) {
    let mut owned_daemon = !daemon_preexisting;
    let initial_mode = if start_idle {
        crate::tray_memory::TraySyncMode::Idle
    } else {
        crate::tray_memory::TraySyncMode::Active
    };
    let mut throttle = crate::tray_memory::TrayRefreshThrottle::new(initial_mode);
    let mut host = open_local_host_refreshed(&dirs).await;

    // Initial lightweight cached update check; drop DesktopUpdater immediately afterward so
    // an idle reqwest/rustls HTTP client is never pinned in tray RAM.
    if !DesktopUpdater::auto_disabled()
        && let Ok(mut u) = DesktopUpdater::for_current_process_dirs(dirs.clone())
        && u.prefs().auto_check
        && let UpdateState::Available(offer) = u.check_cached(false).await
    {
        let ver = offer.version.clone();
        store.update(|s| s.summary.update_version = Some(ver));
        on_changed();
    }

    let mut admin: Option<(AdminClient, String)> = None;
    let mut stream: Option<zenpie_client::EventStream> = None;
    let mut reconnect_delay = Duration::from_millis(600);
    let mut user_paused = false;

    // When booted directly into headless tray mode (`--minimized`), no main-window `session`
    // worker is spawned yet, so start local `zenpied` here to preserve autostart semantics.
    if ensure_daemon_on_start && !daemon_preexisting {
        if let Some(conn) = probe_local_admin(&dirs).await {
            admin = Some(conn);
            owned_daemon = false;
        } else if let Some(bin) = find_daemon_binary(&dirs)
            && let Ok(ctl) = DaemonCtl::start(&DaemonOptions::new(bin)).await
        {
            owned_daemon = !ctl.attached();
            let client = ctl.admin().clone();
            let addr = ctl
                .inference_url()
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .to_string();
            admin = Some((client, addr));
        }
    }

    // Perform one initial snapshot pull while `host` is populated so agent count & summary are
    // immediately accurate, then drop `LocalHost` if starting in tray-idle mode.
    if admin.is_none() && !user_paused {
        admin = probe_local_admin(&dirs).await;
    }
    if let Some((client, addr)) = &admin {
        let ok = pull_live_snapshot(
            client,
            addr,
            &dirs,
            host.as_ref(),
            &store,
            on_changed.as_ref(),
            false,
        )
        .await;
        throttle.mark_pulled(std::time::Instant::now());
        if !ok {
            admin = None;
        }
    } else {
        let agents = build_agent_items(host.as_ref(), &dirs.config, None);
        store.update(|snap| {
            snap.summary.gateway_running = false;
            snap.summary.active_agents = agents.len();
            snap.agents = agents;
        });
        on_changed();
    }
    if throttle.mode() == crate::tray_memory::TraySyncMode::Idle {
        host = None;
        crate::tray_memory::collect_allocator_memory();
    }

    loop {
        if admin.is_none() && !user_paused {
            if let Some(conn) = probe_local_admin(&dirs).await {
                let lightweight = throttle.mode() == crate::tray_memory::TraySyncMode::Idle;
                if pull_live_snapshot(
                    &conn.0,
                    &conn.1,
                    &dirs,
                    host.as_ref(),
                    &store,
                    on_changed.as_ref(),
                    lightweight,
                )
                .await
                {
                    admin = Some(conn);
                    reconnect_delay = Duration::from_millis(600);
                    throttle.mark_pulled(std::time::Instant::now());
                }
            } else if host.is_some() {
                // Still show locally installed agents even before gateway finishes booting.
                let agents = build_agent_items(host.as_ref(), &dirs.config, None);
                store.update(|snap| {
                    snap.summary.gateway_running = false;
                    snap.summary.active_agents = agents.len();
                    snap.agents = agents;
                });
                on_changed();
            }
        }

        if let Some((client, _)) = &admin
            && stream.is_none()
            && let Ok(s) = client.events().await
        {
            stream = Some(s);
        }

        if let Some(sse) = stream.as_mut() {
            let deferred_wait = throttle.next_deferred_delay(std::time::Instant::now());
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    if handle_sync_command(
                        cmd,
                        &dirs,
                        &mut host,
                        &store,
                        on_changed.as_ref(),
                        &mut admin,
                        &mut stream,
                        &mut owned_daemon,
                        &mut user_paused,
                        &mut throttle,
                    ).await {
                        break;
                    }
                }
                () = async {
                    if let Some(delay) = deferred_wait {
                        tokio::time::sleep(delay).await;
                    }
                }, if deferred_wait.is_some() => {
                    if let Some((client, addr)) = &admin {
                        let lightweight = throttle.mode() == crate::tray_memory::TraySyncMode::Idle;
                        let ok = pull_live_snapshot(
                            client,
                            addr,
                            &dirs,
                            host.as_ref(),
                            &store,
                            on_changed.as_ref(),
                            lightweight,
                        ).await;
                        throttle.mark_pulled(std::time::Instant::now());
                        if !ok {
                            admin = None;
                            stream = None;
                        } else if lightweight {
                            crate::tray_memory::collect_allocator_memory();
                        }
                    } else {
                        throttle.mark_pulled(std::time::Instant::now());
                    }
                }
                ev = sse.next() => {
                    match ev {
                        Some(Ok(event)) => {
                            if !crate::tray_memory::should_process_tray_sse_event(&event.event) {
                                continue;
                            }
                            let now = std::time::Instant::now();
                            if !throttle.should_pull_for_sse(now) {
                                throttle.mark_deferred();
                                continue;
                            }
                            if let Some((client, addr)) = &admin {
                                let lightweight = throttle.mode() == crate::tray_memory::TraySyncMode::Idle;
                                let ok = pull_live_snapshot(
                                    client,
                                    addr,
                                    &dirs,
                                    host.as_ref(),
                                    &store,
                                    on_changed.as_ref(),
                                    lightweight,
                                ).await;
                                throttle.mark_pulled(std::time::Instant::now());
                                if !ok {
                                    admin = None;
                                    stream = None;
                                } else if lightweight {
                                    crate::tray_memory::collect_allocator_memory();
                                }
                            }
                        }
                        _ => {
                            stream = None;
                            if let Some((client, addr)) = &admin {
                                let lightweight = throttle.mode() == crate::tray_memory::TraySyncMode::Idle;
                                if !pull_live_snapshot(
                                    client,
                                    addr,
                                    &dirs,
                                    host.as_ref(),
                                    &store,
                                    on_changed.as_ref(),
                                    lightweight,
                                ).await
                                {
                                    admin = None;
                                }
                                throttle.mark_pulled(std::time::Instant::now());
                            }
                        }
                    }
                }
            }
        } else {
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    if handle_sync_command(
                        cmd,
                        &dirs,
                        &mut host,
                        &store,
                        on_changed.as_ref(),
                        &mut admin,
                        &mut stream,
                        &mut owned_daemon,
                        &mut user_paused,
                        &mut throttle,
                    ).await {
                        break;
                    }
                }
                () = tokio::time::sleep(reconnect_delay) => {
                    reconnect_delay = (reconnect_delay * 2).min(Duration::from_secs(5));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_sync_command(
    cmd: SyncCommand,
    dirs: &Dirs,
    host: &mut Option<LocalHost>,
    store: &TrayStore,
    on_changed: &dyn Fn(),
    admin: &mut Option<(AdminClient, String)>,
    stream: &mut Option<zenpie_client::EventStream>,
    owned_daemon: &mut bool,
    user_paused: &mut bool,
    throttle: &mut crate::tray_memory::TrayRefreshThrottle,
) -> bool {
    match cmd {
        SyncCommand::SetIdle(idle) => {
            if idle {
                throttle.set_mode(crate::tray_memory::TraySyncMode::Idle);
                // Release `LocalHost` (wasmi engine, reqwest HTTP client, scan/catalog caches)
                // while hidden in tray; cached `TraySnapshot` keeps tooltip counts intact.
                *host = None;
                crate::tray_memory::collect_allocator_memory();
            } else {
                throttle.set_mode(crate::tray_memory::TraySyncMode::Active);
            }
            false
        }
        SyncCommand::RefreshAll => {
            if let Some(h) = host.as_ref() {
                let _ = h.refresh().await;
            } else {
                *host = open_local_host_refreshed(dirs).await;
            }
            if admin.is_none() {
                *admin = probe_local_admin(dirs).await;
            }
            if let Some((client, addr)) = admin.as_ref() {
                let ok =
                    pull_live_snapshot(client, addr, dirs, host.as_ref(), store, on_changed, false)
                        .await;
                throttle.mark_pulled(std::time::Instant::now());
                if !ok {
                    *admin = None;
                    *stream = None;
                }
            } else {
                let agents = build_agent_items(host.as_ref(), &dirs.config, None);
                store.update(|s| {
                    s.summary.gateway_running = false;
                    s.summary.active_agents = agents.len();
                    s.agents = agents;
                });
                on_changed();
            }
            if throttle.mode() == crate::tray_memory::TraySyncMode::Idle {
                *host = None;
                crate::tray_memory::collect_allocator_memory();
            }
            false
        }
        SyncCommand::RefreshQuotas => {
            if admin.is_none() {
                *admin = probe_local_admin(dirs).await;
            }
            let Some((client, _)) = admin.as_ref() else {
                return false;
            };
            store.update(|s| s.quotas_loading = true);
            on_changed();
            match client.provider_quotas_configured().await {
                Ok(resp) => {
                    let items = build_quota_items(&resp);
                    store.update(|s| {
                        s.quotas = items;
                        s.quotas_loading = false;
                        s.status_notice = None;
                    });
                }
                Err(e) => {
                    store.update(|s| {
                        s.quotas_loading = false;
                        s.status_notice = Some(format!("额度刷新失败：{e}"));
                    });
                }
            }
            on_changed();
            false
        }
        SyncCommand::ToggleGateway => {
            let running = store.snapshot().summary.gateway_running;
            store.update(|s| {
                s.gateway_busy = true;
                s.status_notice = None;
            });
            on_changed();

            if running {
                *user_paused = true;
                *stream = None;
                *admin = None;
                match stop_local_daemon_ipc(dirs).await {
                    Ok(()) => {
                        store.update(|s| {
                            s.summary.gateway_running = false;
                            s.uptime_secs = 0;
                            s.gateway_busy = false;
                            s.status_notice = Some("本地服务已暂停".into());
                        });
                    }
                    Err(err) => {
                        store.update(|s| {
                            s.gateway_busy = false;
                            s.status_notice = Some(err);
                        });
                    }
                }
            } else {
                *user_paused = false;
                if let Some(bin) = find_daemon_binary(dirs) {
                    match DaemonCtl::start(&DaemonOptions::new(bin)).await {
                        Ok(ctl) => {
                            *owned_daemon = !ctl.attached();
                            let client = ctl.admin().clone();
                            let addr = ctl
                                .inference_url()
                                .trim_start_matches("http://")
                                .trim_start_matches("https://")
                                .to_string();
                            let lightweight =
                                throttle.mode() == crate::tray_memory::TraySyncMode::Idle;
                            let _ = pull_live_snapshot(
                                &client,
                                &addr,
                                dirs,
                                host.as_ref(),
                                store,
                                on_changed,
                                lightweight,
                            )
                            .await;
                            throttle.mark_pulled(std::time::Instant::now());
                            *admin = Some((client, addr));
                            store.update(|s| {
                                s.gateway_busy = false;
                                s.status_notice = Some("本地服务已启动".into());
                            });
                        }
                        Err(err) => {
                            store.update(|s| {
                                s.gateway_busy = false;
                                s.status_notice = Some(format!("启动本地服务失败：{err}"));
                            });
                        }
                    }
                } else {
                    store.update(|s| {
                        s.gateway_busy = false;
                        s.status_notice = Some("未找到本地服务程序（zenpied）".into());
                    });
                }
            }
            on_changed();
            false
        }
        SyncCommand::CheckUpdates => {
            store.update(|s| {
                s.checking_updates = true;
                s.status_notice = Some("正在检查更新…".into());
            });
            on_changed();
            if let Ok(mut u) = DesktopUpdater::for_current_process_dirs(dirs.clone()) {
                match u.check_cached(true).await {
                    UpdateState::Available(offer) => {
                        let ver = offer.version.clone();
                        store.update(|s| {
                            s.checking_updates = false;
                            s.summary.update_version = Some(ver.clone());
                            s.status_notice = Some(format!("发现新版本 v{ver}，可在主窗口更新"));
                        });
                    }
                    UpdateState::UpToDate => {
                        store.update(|s| {
                            s.checking_updates = false;
                            s.summary.update_version = None;
                            s.status_notice = Some("当前已是最新版本".into());
                        });
                    }
                    UpdateState::Ready(prep) => {
                        let ver = prep.version.clone();
                        store.update(|s| {
                            s.checking_updates = false;
                            s.summary.update_version = Some(ver.clone());
                            s.status_notice = Some(format!("v{ver} 已就绪，重启即可更新"));
                        });
                    }
                    UpdateState::Failed(msg) => {
                        store.update(|s| {
                            s.checking_updates = false;
                            s.status_notice = Some(format!("检查更新失败：{msg}"));
                        });
                    }
                    _ => {
                        store.update(|s| s.checking_updates = false);
                    }
                }
            } else {
                store.update(|s| {
                    s.checking_updates = false;
                    s.status_notice = Some("当前构建未启用自动更新".into());
                });
            }
            if throttle.mode() == crate::tray_memory::TraySyncMode::Idle {
                crate::tray_memory::collect_allocator_memory();
            }
            on_changed();
            false
        }
        SyncCommand::GracefulShutdown { scope, reply } => {
            *stream = None;
            *host = None;
            let active_admin = admin.take();
            if scope.should_stop_daemon(*owned_daemon)
                && stop_local_daemon_ipc(dirs).await.is_err()
                && let Some((client, _)) = active_admin
            {
                let _ = client.shutdown().await;
            }
            let _ = reply.send(());
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_popover_above_windows_bottom_taskbar_with_6px_gap() {
        let work = RectF::new(0.0, 0.0, 1920.0, 1032.0);
        // Tray icon sits on bottom taskbar at y=1032..1080 near right edge x=1820..1852
        let anchor = TrayAnchor {
            anchor_rect: RectF::new(1820.0, 1032.0, 32.0, 48.0),
            work_area: work,
            edge: infer_anchor_edge(RectF::new(1820.0, 1032.0, 32.0, 48.0), work, false),
            display_id_raw: None,
        };
        assert_eq!(anchor.edge, PopoverAnchorEdge::Bottom);
        assert_eq!(
            open_button_placement(anchor.edge),
            OpenButtonPlacement::Footer
        );

        let placed = compute_popover_placement(&anchor, 420.0);
        assert_eq!(placed.bounds.width, POPOVER_WIDTH);
        assert_eq!(placed.bounds.height, 420.0);
        // Clamped away from right edge with POPOVER_SCREEN_MARGIN
        assert_eq!(placed.bounds.right(), work.right() - POPOVER_SCREEN_MARGIN);
        // Sits exactly 6px above bottom work area
        assert_eq!(placed.bounds.bottom(), work.bottom() - POPOVER_EDGE_GAP);
        assert!(placed.bounds.x >= work.x);
        assert!(placed.bounds.y >= work.y);
    }

    #[test]
    fn clamps_popover_below_macos_top_menubar_with_6px_gap() {
        let work = RectF::new(0.0, 25.0, 1512.0, 957.0);
        // Tray icon sits inside top menubar at y=0..25 near right edge x=1320..1348
        let anchor_rect = RectF::new(1320.0, 0.0, 28.0, 25.0);
        let edge = infer_anchor_edge(anchor_rect, work, true);
        assert_eq!(edge, PopoverAnchorEdge::Top);
        assert_eq!(open_button_placement(edge), OpenButtonPlacement::Header);

        let anchor = TrayAnchor {
            anchor_rect,
            work_area: work,
            edge,
            display_id_raw: None,
        };
        let placed = compute_popover_placement(&anchor, 440.0);
        assert_eq!(placed.bounds.width, POPOVER_WIDTH);
        assert_eq!(placed.bounds.height, 440.0);
        assert_eq!(placed.bounds.y, work.y + POPOVER_EDGE_GAP);
        assert!(placed.bounds.right() <= work.right() - POPOVER_SCREEN_MARGIN + 0.01);
        assert!(placed.bounds.x >= work.x + POPOVER_SCREEN_MARGIN - 0.01);
    }

    #[test]
    fn clamps_popover_safely_on_narrow_and_negative_multi_monitor_edges() {
        // Left secondary monitor at negative x coordinates with narrow width & short height
        let work = RectF::new(-400.0, 0.0, 380.0, 360.0);
        let anchor = TrayAnchor {
            anchor_rect: RectF::new(-395.0, 360.0, 24.0, 40.0),
            work_area: work,
            edge: PopoverAnchorEdge::Bottom,
            display_id_raw: Some(42),
        };
        let placed = compute_popover_placement(&anchor, 520.0);
        assert!(placed.bounds.width <= work.width);
        assert!(placed.bounds.height <= work.height);
        assert!(placed.bounds.x >= work.x);
        assert!(placed.bounds.right() <= work.right() + 0.01);
        assert!(placed.bounds.y >= work.y);
        assert!(placed.bounds.bottom() <= work.bottom() + 0.01);
    }

    #[test]
    fn reopen_restores_main_for_dock_but_not_adjacent_tray_click() {
        assert!(should_show_main_on_reopen(None));
        assert!(!should_show_main_on_reopen(Some(Duration::ZERO)));
        assert!(!should_show_main_on_reopen(Some(
            TRAY_CLICK_REOPEN_SUPPRESSION - Duration::from_millis(1)
        )));
        assert!(should_show_main_on_reopen(Some(
            TRAY_CLICK_REOPEN_SUPPRESSION
        )));
    }

    #[test]
    fn close_to_tray_vs_explicit_quit_decision_matrix() {
        // Windows/macOS normal close with close_to_tray=true -> hide to tray
        assert_eq!(
            decide_window_close(CloseDecisionInput {
                supports_tray: true,
                close_to_tray_pref: true,
                explicit_quit: false,
                demo_mode: false,
                has_exit_after: false,
            }),
            CloseAction::HideToTray
        );
        // Explicit Quit -> always allow close
        assert_eq!(
            decide_window_close(CloseDecisionInput {
                supports_tray: true,
                close_to_tray_pref: true,
                explicit_quit: true,
                demo_mode: false,
                has_exit_after: false,
            }),
            CloseAction::AllowClose
        );
        // User disabled close_to_tray in Settings -> allow close
        assert_eq!(
            decide_window_close(CloseDecisionInput {
                supports_tray: true,
                close_to_tray_pref: false,
                explicit_quit: false,
                demo_mode: false,
                has_exit_after: false,
            }),
            CloseAction::AllowClose
        );
        // Linux (no tray) -> PRODUCT.md mandates direct close-to-exit
        assert_eq!(
            decide_window_close(CloseDecisionInput {
                supports_tray: false,
                close_to_tray_pref: true,
                explicit_quit: false,
                demo_mode: false,
                has_exit_after: false,
            }),
            CloseAction::AllowClose
        );
        // --demo or --exit-after-ms smoke tests -> always allow close
        assert_eq!(
            decide_window_close(CloseDecisionInput {
                supports_tray: true,
                close_to_tray_pref: true,
                explicit_quit: false,
                demo_mode: true,
                has_exit_after: false,
            }),
            CloseAction::AllowClose
        );
        assert_eq!(
            decide_window_close(CloseDecisionInput {
                supports_tray: true,
                close_to_tray_pref: true,
                explicit_quit: false,
                demo_mode: false,
                has_exit_after: true,
            }),
            CloseAction::AllowClose
        );
    }

    #[test]
    fn quick_menu_uses_everyday_chinese_and_separator_above_dual_quit() {
        let mut summary = TrayStatusSummary {
            gateway_running: true,
            gateway_addr: "127.0.0.1:3625".into(),
            update_version: Some("0.5.0".into()),
            ..TrayStatusSummary::default()
        };
        let menu = TrayMenuModel::from_summary(&summary, false, false);
        assert_eq!(menu.items.len(), 7);
        assert_eq!(
            menu.items[0],
            TrayMenuItem::Action {
                id: MENU_ID_OPEN,
                label: "打开 ZenPie 主窗口".into(),
                enabled: true,
            }
        );
        assert_eq!(
            menu.items[1],
            TrayMenuItem::Action {
                id: MENU_ID_GATEWAY,
                label: "本地服务运行中 (:3625)".into(),
                enabled: true,
            }
        );
        assert_eq!(
            menu.items[2],
            TrayMenuItem::Action {
                id: MENU_ID_COPY_ADDR,
                label: "复制服务地址".into(),
                enabled: true,
            }
        );
        assert_eq!(
            menu.items[3],
            TrayMenuItem::Action {
                id: MENU_ID_UPDATE,
                label: "有新版本 v0.5.0".into(),
                enabled: true,
            }
        );
        assert_eq!(menu.items[4], TrayMenuItem::Separator);
        assert_eq!(
            menu.items[5],
            TrayMenuItem::Action {
                id: MENU_ID_QUIT_UI,
                label: "仅退出界面（保持本地服务运行）".into(),
                enabled: true,
            }
        );
        assert_eq!(
            menu.items[6],
            TrayMenuItem::Action {
                id: MENU_ID_QUIT_ALL,
                label: "全部退出（含本地服务）".into(),
                enabled: true,
            }
        );

        // Quick menu placement clamps cleanly to 248px width 6px from bottom taskbar
        let work = RectF::new(0.0, 0.0, 1920.0, 1032.0);
        let anchor = TrayAnchor {
            anchor_rect: RectF::new(1820.0, 1032.0, 32.0, 48.0),
            work_area: work,
            edge: PopoverAnchorEdge::Bottom,
            display_id_raw: None,
        };
        let placed = compute_quick_menu_placement(&anchor, 286.0);
        assert_eq!(placed.bounds.width, QUICK_MENU_WIDTH);
        assert_eq!(placed.bounds.bottom(), work.bottom() - POPOVER_EDGE_GAP);
        assert!(placed.bounds.right() <= work.right() - POPOVER_SCREEN_MARGIN + 0.01);

        // Stopped gateway + no update available
        summary.gateway_running = false;
        summary.update_version = None;
        let stopped_menu = TrayMenuModel::from_summary(&summary, false, false);
        assert_eq!(
            stopped_menu.items[1],
            TrayMenuItem::Action {
                id: MENU_ID_GATEWAY,
                label: "本地服务已暂停（点击启动）".into(),
                enabled: true,
            }
        );
        assert_eq!(
            stopped_menu.items[3],
            TrayMenuItem::Action {
                id: MENU_ID_UPDATE,
                label: "检查更新".into(),
                enabled: true,
            }
        );
    }

    #[test]
    fn quit_scope_decides_whether_local_daemon_stops() {
        assert!(!QuitScope::UiOnly.should_stop_daemon(true));
        assert!(!QuitScope::UiOnly.should_stop_daemon(false));
        assert!(QuitScope::All.should_stop_daemon(true));
        assert!(QuitScope::All.should_stop_daemon(false));
        assert!(QuitScope::OwnedOnly.should_stop_daemon(true));
        assert!(!QuitScope::OwnedOnly.should_stop_daemon(false));
    }

    #[test]
    fn aggregates_today_usage_excluding_yesterday_and_forwarded_hops() {
        let now_ms = 1_750_000_000_000u64;
        let day_start = now_ms - (now_ms % MILLIS_PER_DAY);
        let traces = vec![
            RequestTrace {
                request_id: "r1".into(),
                instance_id: "local".into(),
                started_at_ms: day_start + 1_000,
                kind: "inference".into(),
                status: 200,
                total_ms: 400,
                input_tokens: Some(1000),
                output_tokens: Some(250),
                ..RequestTrace::default()
            },
            RequestTrace {
                request_id: "r2".into(),
                instance_id: "local".into(),
                started_at_ms: day_start + 2_000,
                kind: "inference".into(),
                status: 200,
                total_ms: 600,
                input_tokens: Some(500),
                output_tokens: Some(250),
                ..RequestTrace::default()
            },
            // Yesterday trace -> excluded
            RequestTrace {
                request_id: "old".into(),
                instance_id: "local".into(),
                started_at_ms: day_start.saturating_sub(5_000),
                kind: "inference".into(),
                status: 200,
                total_ms: 999,
                input_tokens: Some(9999),
                output_tokens: Some(9999),
                ..RequestTrace::default()
            },
            // Forwarded hop -> excluded to avoid double counting
            RequestTrace {
                request_id: "via".into(),
                instance_id: "remote".into(),
                started_at_ms: day_start + 3_000,
                kind: "inference".into(),
                via: vec!["local".into()],
                status: 200,
                total_ms: 200,
                input_tokens: Some(500),
                output_tokens: Some(100),
                ..RequestTrace::default()
            },
        ];

        let (reqs, tokens, avg_ms) = aggregate_today_usage(&traces, now_ms);
        assert_eq!(reqs, 2);
        assert_eq!(tokens, 2000);
        assert_eq!(avg_ms, Some(500));
    }

    #[test]
    fn strips_win32_caption_frame_bits_and_enables_ws_popup() {
        // Observed Win32 GWL_STYLE for GPUI `WindowKind::PopUp` (`WS_VISIBLE | WS_CLIPSIBLINGS | WS_CAPTION`).
        const WS_VISIBLE: u32 = 0x1000_0000;
        const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
        let initial = WS_VISIBLE | WS_CLIPSIBLINGS | WIN32_WS_CAPTION | WIN32_WS_THICKFRAME;
        let stripped = strip_popup_frame_style(initial);
        assert_ne!(stripped & WIN32_WS_POPUP, 0);
        assert_ne!(stripped & WS_VISIBLE, 0);
        assert_ne!(stripped & WS_CLIPSIBLINGS, 0);
        assert_eq!(stripped & WIN32_WS_CAPTION, 0);
        assert_eq!(stripped & WIN32_WS_BORDER, 0);
        assert_eq!(stripped & WIN32_WS_DLGFRAME, 0);
        assert_eq!(stripped & WIN32_WS_THICKFRAME, 0);
        // Idempotent on second application.
        assert_eq!(strip_popup_frame_style(stripped), stripped);
    }

    #[test]
    fn identifies_gpui_popup_ex_style_and_validates_client_screen_rect() {
        const WS_EX_APPWINDOW: u32 = 0x0004_0000;
        const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
        assert!(is_gpui_popup_ex_style(
            WIN32_WS_EX_TOOLWINDOW | WIN32_WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP
        ));
        assert!(!is_gpui_popup_ex_style(
            WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP
        ));
        assert!(!is_gpui_popup_ex_style(WIN32_WS_EX_TOOLWINDOW));
        assert!(!is_gpui_popup_ex_style(WIN32_WS_EX_TOPMOST));

        assert_eq!(
            popup_client_screen_rect((-320, 480), (660, 636)),
            Some((-320, 480, 660, 636))
        );
        assert_eq!(popup_client_screen_rect((100, 100), (0, 400)), None);
        assert_eq!(popup_client_screen_rect((100, 100), (400, -1)), None);
    }
}
