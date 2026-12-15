//! Material Design 3 System Tray Mini Popover (`440px` wide × fixed `392px` at `1.0x`)
//! and Right-Click Quick Menu (`248px` wide × `220..340px`) in CPUI immediate mode.
//!
//! 100% safe Rust (`#![forbid(unsafe_code)]`) featuring:
//! - Crisp rounded window compositing across platforms:
//!   - macOS: native frosted vibrancy (`WindowBackdrop::Blurred` / `Mica` / `MicaAlt`) paired
//!     with semi-transparent CPUI surfaces;
//!   - Windows (10 & 11): per-pixel transparent window (`WindowBackdrop::Transparent`) with the
//!     implicit `WS_CAPTION` frame stripped once to borderless `WS_POPUP`, eliminating square/8px
//!     DWM corner artifacts outside our `16px`/`14px` rounded cards;
//! - Fixed popover height across every tab and snapshot update with zero vertical scrollbars and
//!   compact inline pagination (`‹ 1/N ›`), eliminating tab-click screen-position drift completely;
//! - Edge-aware `打开主窗口` placement (`PopoverAnchorEdge::Top` -> top header on macOS;
//!   `PopoverAnchorEdge::Bottom` -> bottom footer beside `退出 ▾` on Windows);
//! - Reliable blur-to-hide (`ui.window_focused()`), Windows foreground-loss & outside-click
//!   defense-in-depth watcher (`sample_popup_focus` + `PopupDismissTracker`), and `Esc`-to-hide;
//! - 3–4 everyday-Chinese pill tabs (`AI 工具` / `用量` / `请求记录` / conditional `工具与技能`
//!   which is strictly omitted when both `mcp_enabled` and `skills_enabled` are false).

mod agents_tab;
mod chrome;
mod menu;
mod tabs;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{Bitmap, Color, Gradient, Key, Ui};
use cpui_icons::IconName;

use crate::prefs::DesktopPrefs;
use crate::tokens::{Palette, WindowBackdrop, clamp_text_scale};
use crate::tray::{
    POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT, POPUP_OUTSIDE_CLICK_GRACE,
    PopoverAnchorEdge, PopupDismissDecision, PopupDismissTracker, PopupFocusWatcher, TrayAnchor,
    TrayEvent, TraySnapshot, TrayStore, compute_popover_placement,
    configure_popup_hwnd_with_bounds, hide_popup_window, logical_rect_to_physical,
    sample_popup_focus,
};
use crate::ui::components::c_alpha;
use crate::ui::{apply_window_backdrop, brand_icon_dark, brand_icon_light};

pub use self::menu::{TrayMenuView, desired_quick_menu_height};

/// Max AI tool rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const AGENTS_PER_PAGE: usize = 4;
/// Max provider quota rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const QUOTAS_PER_PAGE: usize = 3;
/// Max provider quota rows rendered per page when the usage-plugin install banner is also visible.
pub const QUOTAS_PER_PAGE_WITH_BANNER: usize = 2;
/// Max recent request rows rendered in the fixed-height tray popover (full fill, no pagination).
pub const REQUESTS_VISIBLE_COUNT: usize = 5;
/// Max MCP capability/server rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const MCP_PER_PAGE: usize = 4;

/// Compute the per-row height for the `最近请求` tab so [`REQUESTS_VISIBLE_COUNT`] rows fill the
/// full vertical panel cleanly across text scales with zero bottom gap and zero scrollbars.
pub fn recent_request_row_height(text_scale: f32) -> f32 {
    let total_h = fixed_popover_height(text_scale);
    // 2px outer border + 48px header + 46px tabs + 46px footer + 10px body bottom pad
    // + 28px section header (22px + 6px gap) + 2px panel border = 182px.
    let panel_inner_h = (total_h - 182.0).max(160.0);
    let dividers = REQUESTS_VISIBLE_COUNT.saturating_sub(1) as f32;
    ((panel_inner_h - dividers) / REQUESTS_VISIBLE_COUNT as f32).floor()
}

/// Pure slice pagination helper used by tray popover tabs to eliminate vertical scrollbars.
///
/// Returns `(page_slice, clamped_page_index, total_pages)` where `total_pages >= 1`.
pub fn paginate_slice<T>(items: &[T], page: usize, per_page: usize) -> (&[T], usize, usize) {
    let per_page = per_page.max(1);
    if items.is_empty() {
        return (&[], 0, 1);
    }
    let total_pages = items.len().div_ceil(per_page);
    let clamped = page.min(total_pages - 1);
    let start = clamped * per_page;
    let end = (start + per_page).min(items.len());
    (&items[start..end], clamped, total_pages)
}

/// Pill tabs inside the mini tray popover (everyday Chinese copy, zero jargon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PopoverTab {
    /// Detected AI tools with active model, sync mode, and inline context-cap picker.
    #[default]
    Agents,
    /// Today's requests / tokens / latency + provider quota progress bars.
    Usage,
    /// Recent local gateway request traces with inline pagination and jump-to-main action.
    Requests,
    /// MCP & Skills summary — strictly omitted when both `mcp_enabled` and `skills_enabled` are false.
    Tools,
}

impl PopoverTab {
    /// Everyday Chinese display label for the segmented pill tab.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "AI 工具",
            Self::Usage => "用量",
            Self::Requests => "请求记录",
            Self::Tools => "工具与技能",
        }
    }

    /// Matching icon from `cpui-icons`.
    pub const fn icon(self) -> IconName {
        match self {
            Self::Agents => IconName::Terminal,
            Self::Usage => IconName::Cpu,
            Self::Requests => IconName::FileText,
            Self::Tools => IconName::Layers,
        }
    }

    /// Stable key suffix.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Usage => "usage",
            Self::Requests => "requests",
            Self::Tools => "tools",
        }
    }
}

/// Compute the ordered list of visible mini popover pill tabs.
///
/// Strictly omits [`PopoverTab::Tools`] (`工具与技能`) when BOTH `mcp_enabled` and `skills_enabled`
/// are `false`.
pub fn visible_tabs(mcp_enabled: bool, skills_enabled: bool) -> Vec<PopoverTab> {
    let mut tabs = vec![PopoverTab::Agents, PopoverTab::Usage, PopoverTab::Requests];
    if mcp_enabled || skills_enabled {
        tabs.push(PopoverTab::Tools);
    }
    tabs
}

/// Ensure the active tab stays valid when MCP / Skills capabilities are disabled dynamically.
pub const fn normalize_tab(
    current: PopoverTab,
    mcp_enabled: bool,
    skills_enabled: bool,
) -> PopoverTab {
    if matches!(current, PopoverTab::Tools) && !mcp_enabled && !skills_enabled {
        PopoverTab::Agents
    } else {
        current
    }
}

/// Compute the fixed mini popover height from user `text_scale` (`392px` at `1.0x`).
///
/// Intentionally independent of active tab and snapshot item counts so switching tabs or
/// receiving asynchronous quota/snapshot updates never resizes or shifts the popup window.
pub fn fixed_popover_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (POPOVER_FIXED_HEIGHT * (0.72 + 0.28 * scale))
        .round()
        .clamp(POPOVER_MIN_HEIGHT, POPOVER_MAX_HEIGHT)
}

/// Compatibility wrapper returning [`fixed_popover_height`] for `text_scale`.
pub fn desired_popover_height_scaled(
    _snapshot: &TraySnapshot,
    _tab: PopoverTab,
    text_scale: f32,
) -> f32 {
    fixed_popover_height(text_scale)
}

/// Compatibility wrapper returning [`fixed_popover_height`] at `1.0x` text scale.
pub fn desired_popover_height(_snapshot: &TraySnapshot, _tab: PopoverTab) -> f32 {
    fixed_popover_height(1.0)
}

/// Resolve the tray popup [`WindowBackdrop`] for a given target OS.
///
/// - **Windows (`is_windows = true`)**: always uses [`WindowBackdrop::Transparent`] so per-pixel
///   alpha clips cleanly to our exact `16px`/`14px` rounded card contour without DWM rectangular
///   or 8px corner bleed on Windows 10/11.
/// - **Non-Windows (macOS)**: uses at least [`WindowBackdrop::Blurred`] so native `NSVisualEffectView`
///   frosted vibrancy stays active even when the main window uses a solid preset.
pub const fn popover_backdrop_for_os(palette: &Palette, is_windows: bool) -> WindowBackdrop {
    if is_windows {
        WindowBackdrop::Transparent
    } else {
        match palette.backdrop {
            WindowBackdrop::Opaque => WindowBackdrop::Blurred,
            other => other,
        }
    }
}

/// Resolve the tray popup [`WindowBackdrop`] for the current compile target.
pub const fn popover_backdrop(palette: &Palette) -> WindowBackdrop {
    popover_backdrop_for_os(palette, cfg!(target_os = "windows"))
}

/// Resolve the outer rounded card background opacity for tray popups.
pub fn popup_surface_alpha(palette: &Palette, is_quick_menu: bool, is_windows: bool) -> f32 {
    if is_windows {
        if palette.is_translucent() {
            if is_quick_menu { 0.93 } else { 0.92 }
        } else if is_quick_menu {
            0.96
        } else {
            0.95
        }
    } else if is_quick_menu {
        if palette.is_translucent() { 0.82 } else { 0.90 }
    } else if palette.is_translucent() {
        if palette.is_dark() { 0.80 } else { 0.78 }
    } else {
        0.88
    }
}

/// Resolve gradient stop opacity for tray popups on translucent gradient themes.
pub fn popup_gradient_alpha(base_alpha: f32, is_windows: bool) -> f32 {
    let clamped = base_alpha.clamp(0.0, 1.0);
    if is_windows {
        clamped.max(0.92)
    } else {
        clamped
    }
}

/// Resolve the outer `1px` border color for tray popups.
pub fn popup_border_color(palette: &Palette, is_windows: bool) -> Color {
    if is_windows {
        c_alpha(
            palette.border_strong,
            if palette.is_dark() { 0.58 } else { 0.68 },
        )
    } else {
        c_alpha(
            palette.hairline,
            if palette.is_dark() { 0.72 } else { 0.85 },
        )
    }
}

/// Mask sensitive account / provider labels when `hide_accounts` privacy mode is enabled.
pub fn mask_if_hidden(value: &str, hide_accounts: bool) -> String {
    crate::ui::components::mask_account(value, hide_accounts)
}

/// Callback used by [`TrayPopoverView`] to emit [`TrayEvent`] actions to the application host.
pub type PopoverEventCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;
/// Callback invoked whenever the popover hides itself (blur, Esc, or action-induced dismiss).
pub type PopoverDismissCallback = Arc<dyn Fn() + Send + Sync>;

pub(super) fn strip_leading_v(ver: &str) -> &str {
    ver.trim().trim_start_matches('v')
}

pub(super) fn status_dot_color(palette: &Palette, snap: &TraySnapshot) -> u32 {
    if snap.gateway_busy {
        palette.warn
    } else if snap.summary.gateway_running {
        palette.ok
    } else {
        palette.text_tertiary
    }
}

pub(super) fn popup_gradient(palette: &Palette, is_windows: bool) -> Option<Gradient> {
    palette.shell_gradient.map(|grad| {
        Gradient::linear(
            grad.angle_deg,
            c_alpha(
                grad.start_rgb,
                popup_gradient_alpha(grad.start_alpha, is_windows),
            ),
            c_alpha(
                grad.end_rgb,
                popup_gradient_alpha(grad.end_alpha, is_windows),
            ),
        )
    })
}

pub(super) fn extract_win32_hwnd(ui: &Ui<'_>) -> isize {
    if let Ok(handle) = ui.window_handle()
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        win32.hwnd.get()
    } else {
        0
    }
}

/// CPUI immediate-mode system tray mini popover view (`440px × 392px` at `1.0x`, zero scroll).
pub struct TrayPopoverView {
    store: TrayStore,
    cached_rev: u64,
    cached_snap: Arc<TraySnapshot>,
    prefs: DesktopPrefs,
    anchor: Option<TrayAnchor>,
    anchor_edge: PopoverAnchorEdge,
    tab: PopoverTab,
    agents_page: usize,
    quotas_page: usize,
    mcp_page: usize,
    /// Agent plugin ID whose compact single-row inline context preset bar is currently open.
    context_picker_agent: Option<String>,
    brand_light: Option<Bitmap>,
    brand_dark: Option<Bitmap>,
    copied_endpoint: bool,
    copied_until: Option<Instant>,
    was_focused: bool,
    window_placed: bool,
    dismissed: bool,
    popup_hwnd: isize,
    opened_at: Instant,
    dismiss_tracker: PopupDismissTracker,
    focus_watcher: Option<PopupFocusWatcher>,
    applied_backdrop: Option<(WindowBackdrop, bool)>,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
    #[cfg(test)]
    pub(super) test_probes: PopoverTestProbes,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(super) struct PopoverTestProbes {
    pub(super) requests_panel_rect: Option<cpui::Rect>,
    pub(super) request_row_rects: Vec<(String, cpui::Rect)>,
    pub(super) mcp_header_text: Option<String>,
    pub(super) mcp_rows: Vec<(String, String)>,
    pub(super) usage_install_banner_rect: Option<cpui::Rect>,
    pub(super) usage_manage_link_rect: Option<cpui::Rect>,
    pub(super) usage_quota_row_rects: Vec<(String, cpui::Rect)>,
    pub(super) footer_rect: Option<cpui::Rect>,
    pub(super) open_main_button_rect: Option<cpui::Rect>,
}

impl std::fmt::Debug for TrayPopoverView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayPopoverView")
            .field("anchor_edge", &self.anchor_edge)
            .field("tab", &self.tab)
            .field("dismissed", &self.dismissed)
            .finish_non_exhaustive()
    }
}

impl TrayPopoverView {
    /// Construct a new CPUI tray popover bound to [`TrayStore`] and [`DesktopPrefs`].
    pub fn new(
        store: TrayStore,
        prefs: DesktopPrefs,
        anchor_edge: PopoverAnchorEdge,
        on_event: PopoverEventCallback,
        on_dismiss: PopoverDismissCallback,
    ) -> Self {
        let rev = store.revision();
        let snap = Arc::new(store.snapshot());
        let tab = normalize_tab(
            PopoverTab::Agents,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        Self {
            store,
            cached_rev: rev,
            cached_snap: snap,
            prefs,
            anchor: None,
            anchor_edge,
            tab,
            agents_page: 0,
            quotas_page: 0,
            mcp_page: 0,
            context_picker_agent: None,
            brand_light: brand_icon_light(),
            brand_dark: brand_icon_dark(),
            copied_endpoint: false,
            copied_until: None,
            was_focused: false,
            window_placed: false,
            dismissed: false,
            popup_hwnd: 0,
            opened_at: Instant::now(),
            dismiss_tracker: PopupDismissTracker::new(),
            focus_watcher: None,
            applied_backdrop: None,
            on_event,
            on_dismiss,
            #[cfg(test)]
            test_probes: PopoverTestProbes::default(),
        }
    }

    /// Attach the resolved [`TrayAnchor`] so Windows snaps the borderless popup accurately
    /// to the taskbar work-area edge across DPI scales.
    pub fn with_anchor(mut self, anchor: TrayAnchor) -> Self {
        self.anchor_edge = anchor.edge;
        self.anchor = Some(anchor);
        self
    }

    /// Update active preferences (theme, font, privacy mask).
    pub fn set_prefs(&mut self, prefs: DesktopPrefs) {
        self.prefs = prefs;
    }

    /// Active popover tab.
    pub const fn active_tab(&self) -> PopoverTab {
        self.tab
    }

    /// Programmatically select a tab (used in headless tests).
    pub fn set_tab(&mut self, tab: PopoverTab) {
        let (mcp, skills) = self
            .store
            .read(|s| (s.summary.mcp_enabled, s.summary.skills_enabled));
        self.tab = normalize_tab(tab, mcp, skills);
        self.context_picker_agent = None;
    }

    fn current_snapshot(&mut self) -> Arc<TraySnapshot> {
        let rev = self.store.revision();
        if rev != self.cached_rev {
            self.cached_snap = Arc::new(self.store.snapshot());
            self.cached_rev = rev;
        }
        Arc::clone(&self.cached_snap)
    }

    fn target_physical_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let anchor = self.anchor?;
        let desired_h = fixed_popover_height(self.prefs.text_scale);
        let placed = compute_popover_placement(&anchor, desired_h);
        Some(logical_rect_to_physical(placed.bounds, anchor.scale_factor))
    }

    pub(super) fn emit(&self, event: TrayEvent) {
        (self.on_event)(event);
    }

    pub(super) fn dismiss(&mut self, ui: &mut Ui<'_>) {
        if self.dismissed {
            return;
        }
        self.dismissed = true;
        self.context_picker_agent = None;
        self.focus_watcher = None;
        hide_popup_window(self.popup_hwnd);
        (self.on_dismiss)();
        ui.close_window();
    }

    pub(super) fn copy_endpoint(&mut self, url: String, ui: &mut Ui<'_>) {
        ui.copy_text(url);
        self.copied_endpoint = true;
        let deadline = Instant::now() + Duration::from_millis(1800);
        self.copied_until = Some(deadline);
        ui.request_repaint_after(Duration::from_millis(1800));
    }

    pub(super) fn select_tab(&mut self, tab: PopoverTab, snap: &TraySnapshot) {
        let next = normalize_tab(tab, snap.summary.mcp_enabled, snap.summary.skills_enabled);
        if self.tab != next {
            self.tab = next;
            self.context_picker_agent = None;
            if next == PopoverTab::Usage
                && !snap.quotas_loading
                && !snap.demo_mode
                && snap.summary.gateway_running
            {
                self.emit(TrayEvent::EnsureQuotasCached);
            }
        }
    }

    fn poll_window_lifecycle(&mut self, ui: &mut Ui<'_>) -> bool {
        if self.dismissed {
            return false;
        }

        if let Some(until) = self.copied_until {
            let now = Instant::now();
            if now >= until {
                self.copied_endpoint = false;
                self.copied_until = None;
            } else {
                ui.request_repaint_after(until.saturating_duration_since(now));
            }
        }

        if self.popup_hwnd == 0 {
            self.popup_hwnd = extract_win32_hwnd(ui);
        }
        if !self.window_placed {
            self.window_placed = true;
            if self.popup_hwnd != 0 {
                let hwnd = configure_popup_hwnd_with_bounds(
                    self.popup_hwnd,
                    self.target_physical_rect(),
                    true,
                );
                if hwnd != 0 {
                    self.popup_hwnd = hwnd;
                }
                if self.focus_watcher.is_none() {
                    self.focus_watcher = PopupFocusWatcher::start(
                        self.popup_hwnd,
                        self.opened_at,
                        Arc::clone(&self.on_dismiss),
                    );
                }
            }
        }

        // Key::Escape excludes open nested popovers (such as the Windows `退出 ▾` menu),
        // so Escape closes the nested menu first and the whole tray popover on the next press.
        if ui.key_pressed(Key::Escape) {
            self.dismiss(ui);
            return false;
        }

        if ui.window_focused() {
            self.was_focused = true;
        } else if self.was_focused && self.opened_at.elapsed() >= POPUP_OUTSIDE_CLICK_GRACE {
            self.dismiss(ui);
            return false;
        }

        if self.popup_hwnd != 0
            && let Some(sample) = sample_popup_focus(self.popup_hwnd)
        {
            match self
                .dismiss_tracker
                .evaluate(self.opened_at.elapsed(), sample)
            {
                PopupDismissDecision::KeepOpen => {
                    if self.focus_watcher.is_none() {
                        ui.request_repaint_after(Duration::from_millis(60));
                    }
                }
                PopupDismissDecision::DismissForegroundLost
                | PopupDismissDecision::DismissOutsideClick => {
                    self.dismiss(ui);
                    return false;
                }
            }
        }

        true
    }

    fn handle_tab_number_keys(&mut self, ui: &Ui<'_>, snap: &TraySnapshot) {
        let text = &ui.input().text;
        if text.is_empty() {
            return;
        }
        let tabs = visible_tabs(snap.summary.mcp_enabled, snap.summary.skills_enabled);
        for ch in text.chars() {
            let idx = match ch {
                '1' => Some(0),
                '2' => Some(1),
                '3' => Some(2),
                '4' => Some(3),
                _ => None,
            };
            if let Some(i) = idx
                && let Some(&tab) = tabs.get(i)
            {
                self.select_tab(tab, snap);
            }
        }
    }

    /// Render the CPUI tray mini popover into `ui`.
    pub fn render_ui(&mut self, ui: &mut Ui<'_>) {
        if !self.poll_window_lifecycle(ui) {
            return;
        }

        let snap = self.current_snapshot();
        let system_is_dark = ui.theme().is_dark();
        let palette = self.prefs.resolve_palette(system_is_dark);
        let desired_backdrop = (popover_backdrop(&palette), palette.is_dark());
        if self.applied_backdrop != Some(desired_backdrop) {
            apply_window_backdrop(ui, desired_backdrop.0, desired_backdrop.1);
            self.applied_backdrop = Some(desired_backdrop);
        }
        self.tab = normalize_tab(
            self.tab,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        self.handle_tab_number_keys(ui, &snap);

        let is_windows = cfg!(target_os = "windows");
        let frosted_alpha = popup_surface_alpha(&palette, false, is_windows);
        let grad = popup_gradient(&palette, is_windows);
        let solid_bg = c_alpha(palette.sidebar, frosted_alpha);
        let border = popup_border_color(&palette, is_windows);

        #[cfg(test)]
        {
            self.test_probes = PopoverTestProbes::default();
        }
        let mut quit_trigger = None;

        ui.column()
            .w_fill()
            .h_fill()
            .rounded(16.0)
            .overflow_hidden()
            .border(1.0, border)
            .when_some(grad, |col, g| col.bg_gradient(g))
            .when(grad.is_none(), |col| col.bg(solid_bg))
            .children(|ui| {
                self.render_header(ui, &palette, &snap);
                self.render_tabs(ui, &palette, &snap);

                ui.column()
                    .w_fill()
                    .h_fill()
                    .overflow_hidden()
                    .px(16.0)
                    .pb(10.0)
                    .children(|ui| match self.tab {
                        PopoverTab::Agents => self.render_agents_tab(ui, &palette, &snap),
                        PopoverTab::Usage => self.render_usage_tab(ui, &palette, &snap),
                        PopoverTab::Requests => self.render_requests_tab(ui, &palette, &snap),
                        PopoverTab::Tools => self.render_tools_tab(ui, &palette, &snap),
                    });

                quit_trigger = self.render_footer(ui, &palette, &snap);
            });

        if let Some(trigger) = quit_trigger {
            self.render_quit_menu_popover(ui, &palette, &trigger);
        }
    }
}
