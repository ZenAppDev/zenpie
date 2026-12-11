//! Google Material Design 3 System Tray Mini Popover (`440px` wide × fixed `392px` at `1.0x`)
//! and Right-Click Quick Menu (`248px` wide × `220..340px`).
//!
//! 100% safe Rust GPUI views (`#![forbid(unsafe_code)]`) featuring:
//! - Crisp rounded window compositing across platforms:
//!   - macOS: native frosted vibrancy (`WindowBackgroundAppearance::Blurred`) harmonized with
//!     [`DesktopPrefs`] and [`Palette::resolve`];
//!   - Windows (10 & 11): per-pixel DirectComposition alpha (`WindowBackgroundAppearance::Transparent`)
//!     with `gpui_base::Root`'s default square background cleared to transparent and the implicit
//!     `WS_CAPTION` frame stripped once to borderless `WS_POPUP`, eliminating square/8px DWM corner
//!     artifacts outside GPUI's `16px`/`14px` rounded borders;
//! - Warm reusable hidden popup HWNDs on Windows (`ShowWindow(SW_HIDE/SW_SHOW)`) for instant <15ms
//!   opens without tearing down `D3D11Renderer`, shaders, DirectComposition visuals, or glyph atlas;
//! - Fixed popover height across every tab and snapshot update with zero vertical scrollbars and
//!   compact inline pagination (`‹ 1/N ›`), eliminating tab-click screen-position drift completely;
//! - Edge-aware `打开主窗口` placement (`PopoverAnchorEdge::Top` -> top header on macOS;
//!   `PopoverAnchorEdge::Bottom` -> bottom footer beside `退出` on Windows);
//! - Reliable blur-to-hide (`observe_window_activation`), Windows foreground-loss & outside-click
//!   defense-in-depth watcher (paused completely while hidden), and `Esc`-to-hide;
//! - 3–4 everyday-Chinese Google pill tabs (`AI 工具` / `用量` / `请求记录` / conditional `工具与技能`
//!   which is strictly omitted when both `mcp_enabled` and `skills_enabled` are false).

mod agents_tab;
mod chrome;
mod menu;
mod tabs;
#[cfg(test)]
mod tests;

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::prefs::DesktopPrefs;
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, ThemePreset, WindowBackdrop, clamp_text_scale,
};
use crate::tray::{
    POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT, PopoverAnchorEdge,
    PopupDismissDecision, PopupDismissTracker, TrayAnchor, TrayEvent, TraySnapshot, TrayStore,
    compute_popover_placement, configure_popup_hwnd_with_bounds, hide_popup_window,
    logical_rect_to_physical, sample_popup_focus,
};
use crate::ui::{apply_theme_spec, window_background_appearance};

pub use self::menu::{TrayMenuView, desired_quick_menu_height};

const BRAND_ICON_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");
const BRAND_ICON_DARK_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-dark-64.png");

static BRAND_ICON_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        BRAND_ICON_LIGHT_PNG.to_vec(),
    ))
});
static BRAND_ICON_DARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        BRAND_ICON_DARK_PNG.to_vec(),
    ))
});

static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

/// Max AI tool rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const AGENTS_PER_PAGE: usize = 4;
/// Max provider quota rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const QUOTAS_PER_PAGE: usize = 3;
/// Max recent request rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const REQUESTS_PER_PAGE: usize = 4;
/// Max MCP server rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const MCP_PER_PAGE: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PopupThemeSig {
    preset: ThemePreset,
    mode: AppearanceMode,
    accent: AccentPreset,
    ui_font: Option<String>,
    mono_font: Option<String>,
    scale_milli: u32,
    system_is_dark: bool,
}

impl PopupThemeSig {
    fn from_prefs(prefs: &DesktopPrefs, system_is_dark: bool) -> Self {
        let scale = clamp_text_scale(prefs.text_scale);
        Self {
            preset: prefs.theme_preset,
            mode: prefs.appearance_mode,
            accent: prefs.accent,
            ui_font: prefs.ui_font.clone(),
            mono_font: prefs.mono_font.clone(),
            scale_milli: (scale * 1000.0).round() as u32,
            system_is_dark,
        }
    }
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
    /// Detected AI tools with active model and provider badge.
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

    /// Matching Lucide icon from `gpui-kit-assets`.
    pub const fn icon(self) -> IconName {
        match self {
            Self::Agents => IconName::Bot,
            Self::Usage => IconName::ChartPie,
            Self::Requests => IconName::FileText,
            Self::Tools => IconName::Frame,
        }
    }

    /// Stable element ID suffix.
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
/// - **Windows (`is_windows = true`)**: always uses [`WindowBackdrop::Transparent`] so GPUI's
///   DirectComposition premultiplied-alpha swapchain clips cleanly to our exact `16px`/`14px`
///   rounded card contour without DWM rectangular/8px acrylic or Mica corner bleed on Windows 10/11.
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
///
/// On Windows, where DirectComposition renders per-pixel alpha directly over sharp desktop content
/// without a rectangular DWM blur pass, a higher translucent opacity preserves crisp legibility
/// while still hinting ambient desktop color. On macOS, native blur vibrancy allows lower opacity.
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
///
/// On Windows (borderless `WS_POPUP` without a DWM window shadow), a slightly higher-contrast
/// border cleanly separates dark cards from dark wallpapers and light cards from white windows.
pub fn popup_border_color(palette: &Palette, is_windows: bool) -> Hsla {
    if is_windows {
        c(palette.border_strong).opacity(if palette.is_dark() { 0.58 } else { 0.68 })
    } else {
        c(palette.hairline).opacity(if palette.is_dark() { 0.72 } else { 0.85 })
    }
}

/// Clear `gpui_base::Root`'s default full-window square background (`WindowState::style`)
/// so pixels outside our rounded `16px`/`14px` tray surfaces stay 100% transparent.
fn clear_popup_root_background(window: &mut Window, cx: &mut App) {
    if let Some(root) = window.root::<gpui_kit::base::Root>().flatten() {
        root.update(cx, |root, cx| {
            root.style().background = Some(gpui_kit::Fill::Color(Hsla::transparent_black().into()));
            cx.notify();
        });
    }
}

/// Mask sensitive account / provider labels when `hide_accounts` privacy mode is enabled.
pub fn mask_if_hidden(value: &str, hide_accounts: bool) -> String {
    if !hide_accounts {
        return value.to_string();
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some((local, domain)) = trimmed.split_once('@') {
        let head: String = local.chars().take(2).collect();
        return format!("{head}•••@{domain}");
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        return "••••".into();
    }
    let head: String = chars.iter().take(2).collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}••••{tail}")
}

/// Callback used by [`TrayPopoverView`] to emit [`TrayEvent`] actions to the application host.
pub type PopoverEventCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;
/// Callback invoked whenever the popover hides itself (blur, Esc, or action-induced dismiss).
pub type PopoverDismissCallback = Arc<dyn Fn() + Send + Sync>;

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn weight(w: u16) -> FontWeight {
    FontWeight(f32::from(w))
}

fn scaled_rem(px_at_1x: f32) -> Rems {
    rems(px_at_1x / 16.0)
}

fn strip_leading_v(ver: &str) -> &str {
    ver.trim().trim_start_matches('v')
}

fn window_is_dark(window: &Window) -> bool {
    matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

fn status_dot_color(palette: &Palette, snap: &TraySnapshot) -> u32 {
    if snap.gateway_busy {
        palette.warn
    } else if snap.summary.gateway_running {
        palette.ok
    } else {
        palette.text_tertiary
    }
}

fn apply_popup_frosted_theme(
    prefs: &DesktopPrefs,
    system_is_dark: bool,
    palette: &Palette,
    last_theme_sig: &mut Option<PopupThemeSig>,
    window: &mut Window,
    cx: &mut App,
) {
    let sig = PopupThemeSig::from_prefs(prefs, system_is_dark);
    let scale = clamp_text_scale(prefs.text_scale);
    let theme_matches =
        last_theme_sig.as_ref() == Some(&sig) && cx.theme().is_dark() == palette.is_dark();
    if !theme_matches {
        // Pass `None` for `window` so `apply_theme_spec` updates global theme tokens without
        // applying the main window's `Mica`/`MicaAlt` backdrop to this popup HWND (on Windows
        // GPUI's `Transparent` arm does not clear `DWMWA_SYSTEMBACKDROP_TYPE` once set).
        apply_theme_spec(
            palette,
            prefs.ui_font.as_deref(),
            prefs.mono_font.as_deref(),
            scale,
            None,
            cx,
        );
        *last_theme_sig = Some(sig);
    }
    window.set_rem_size(px(16.0 * scale));
    window.set_background_appearance(window_background_appearance(popover_backdrop(palette)));
}

fn apply_popup_surface_fill(
    surface: Stateful<Div>,
    palette: &Palette,
    solid_rgb: u32,
    frosted_alpha: f32,
    is_windows: bool,
) -> Stateful<Div> {
    if let Some(grad) = palette.shell_gradient {
        surface.bg(linear_gradient(
            grad.angle_deg,
            linear_color_stop(
                c(grad.start_rgb).opacity(popup_gradient_alpha(grad.start_alpha, is_windows)),
                0.0,
            ),
            linear_color_stop(
                c(grad.end_rgb).opacity(popup_gradient_alpha(grad.end_alpha, is_windows)),
                1.0,
            ),
        ))
    } else {
        surface.bg(c(solid_rgb).opacity(frosted_alpha))
    }
}

/// Frosted Google Material 3 mini popover view rendered inside a `WindowKind::PopUp` window.
pub struct TrayPopoverView {
    store: TrayStore,
    prefs: DesktopPrefs,
    anchor: Option<TrayAnchor>,
    edge: PopoverAnchorEdge,
    tab: PopoverTab,
    agents_page: usize,
    quotas_page: usize,
    requests_page: usize,
    mcp_page: usize,
    /// Agent plugin ID whose compact single-row inline context preset bar is currently open.
    context_picker_agent: Option<String>,
    keep_warm: bool,
    system_is_dark: bool,
    palette: Palette,
    last_theme_sig: Option<PopupThemeSig>,
    brand_light: Arc<Image>,
    brand_dark: Arc<Image>,
    focus_handle: FocusHandle,
    copied_endpoint: bool,
    copy_reset_task: Option<Task<()>>,
    quit_menu_open: bool,
    was_activated: bool,
    configuring_window: bool,
    dismissed: bool,
    popup_hwnd: isize,
    opened_at: Instant,
    dismiss_tracker: PopupDismissTracker,
    open_epoch: u64,
    last_seen_revision: u64,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
    activation_sub: Option<Subscription>,
    appearance_sub: Option<Subscription>,
    _place_task: Option<Task<()>>,
    _sync_watch_task: Option<Task<()>>,
    _focus_watch_task: Option<Task<()>>,
}

impl std::fmt::Debug for TrayPopoverView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayPopoverView")
            .field("edge", &self.edge)
            .field("tab", &self.tab)
            .field("system_is_dark", &self.system_is_dark)
            .finish_non_exhaustive()
    }
}

impl TrayPopoverView {
    /// Construct a new mini popover view bound to the live [`TrayStore`] and persisted [`DesktopPrefs`].
    pub fn new(
        store: TrayStore,
        prefs: DesktopPrefs,
        edge: PopoverAnchorEdge,
        open_epoch: u64,
        on_event: PopoverEventCallback,
        on_dismiss: PopoverDismissCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let system_is_dark = prefs.theme_preset.is_dark();
        let palette = prefs.resolve_palette(system_is_dark);
        let snap = store.snapshot();
        let tab = normalize_tab(
            PopoverTab::Agents,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        let last_seen_revision = store.revision();

        Self {
            store,
            prefs,
            anchor: None,
            edge,
            tab,
            agents_page: 0,
            quotas_page: 0,
            requests_page: 0,
            mcp_page: 0,
            context_picker_agent: None,
            keep_warm: false,
            system_is_dark,
            palette,
            last_theme_sig: None,
            brand_light: BRAND_ICON_LIGHT.clone(),
            brand_dark: BRAND_ICON_DARK.clone(),
            focus_handle: cx.focus_handle(),
            copied_endpoint: false,
            copy_reset_task: None,
            quit_menu_open: false,
            was_activated: false,
            configuring_window: false,
            dismissed: false,
            popup_hwnd: 0,
            opened_at: Instant::now(),
            dismiss_tracker: PopupDismissTracker::new(),
            open_epoch,
            last_seen_revision,
            on_event,
            on_dismiss,
            activation_sub: None,
            appearance_sub: None,
            _place_task: None,
            _sync_watch_task: None,
            _focus_watch_task: None,
        }
    }

    /// Attach the resolved [`TrayAnchor`] so initial placement and warm re-shows stay pixel-aligned
    /// at the taskbar work-area edge across DPI scales.
    pub fn with_anchor(mut self, anchor: TrayAnchor) -> Self {
        self.edge = anchor.edge;
        self.anchor = Some(anchor);
        self
    }

    /// Keep the underlying popup HWND warm and hidden (`ShowWindow(SW_HIDE)`) on dismiss instead
    /// of destroying and recreating the GPUI window / D3D11Renderer on every tray click.
    pub fn with_keep_warm(mut self, keep_warm: bool) -> Self {
        self.keep_warm = keep_warm;
        self
    }

    fn target_physical_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let anchor = self.anchor?;
        let desired_h = fixed_popover_height(self.prefs.text_scale);
        let placed = compute_popover_placement(&anchor, desired_h);
        Some(logical_rect_to_physical(placed.bounds, anchor.scale_factor))
    }

    fn stop_watch_tasks(&mut self) {
        self._place_task = None;
        self._sync_watch_task = None;
        self._focus_watch_task = None;
    }

    /// Run Win32 borderless styling, `SetWindowPos`, and foreground activation on the UI thread
    /// strictly OUTSIDE GPUI's mutable `App` borrow so synchronous `WM_MOVE`/`WM_SIZE` callbacks
    /// never trigger `RefCell already borrowed` errors in `zenpie-desktop.log`.
    fn schedule_window_placement(
        &mut self,
        clear_root_bg: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known_hwnd = self.popup_hwnd;
        let target_rect = self.target_physical_rect();
        let expected_epoch = self.open_epoch;
        self._place_task = Some(cx.spawn_in(window, async move |this, cx| {
            let hwnd = configure_popup_hwnd_with_bounds(known_hwnd, target_rect, true);
            let _ = this.update_in(cx, |this, window, cx| {
                if this.open_epoch != expected_epoch || this.dismissed {
                    return;
                }
                if hwnd != 0 {
                    this.popup_hwnd = hwnd;
                }
                if clear_root_bg {
                    clear_popup_root_background(window, cx);
                }
                this.configuring_window = false;
                window.focus(&this.focus_handle, cx);
                if window.is_window_active() {
                    this.was_activated = true;
                }
            });
        }));
    }

    fn start_watch_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let watch_store = self.store.clone();
        self._sync_watch_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let rev = watch_store.revision();
                let keep_going = this
                    .update_in(cx, |view, _window, cx| {
                        if view.dismissed {
                            return false;
                        }
                        if view.last_seen_revision != rev {
                            view.last_seen_revision = rev;
                            let s = view.store.snapshot();
                            view.tab = normalize_tab(
                                view.tab,
                                s.summary.mcp_enabled,
                                s.summary.skills_enabled,
                            );
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));

        // Windows defense-in-depth watcher: dismisses when OS foreground focus leaves the popup
        // HWND or a fresh mouse click lands outside its screen rect. Completely stopped while hidden.
        self._focus_watch_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                let keep_going = this
                    .update_in(cx, |view, window, _cx| {
                        if view.dismissed {
                            return false;
                        }
                        let hwnd = view.popup_hwnd;
                        if hwnd == 0 {
                            return view.opened_at.elapsed() < Duration::from_millis(250);
                        }
                        let Some(sample) = sample_popup_focus(hwnd) else {
                            return false;
                        };
                        match view
                            .dismiss_tracker
                            .evaluate(view.opened_at.elapsed(), sample)
                        {
                            PopupDismissDecision::KeepOpen => true,
                            PopupDismissDecision::DismissForegroundLost
                            | PopupDismissDecision::DismissOutsideClick => {
                                view.dismiss(window);
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    /// Hide a warm popup initiated by the host (`TrayCoordinator::close_popup`) without destroying
    /// its HWND or emitting a duplicate `on_dismiss` callback.
    pub fn hide_warm(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed = true;
        self.quit_menu_open = false;
        self.context_picker_agent = None;
        self.stop_watch_tasks();
        hide_popup_window(self.popup_hwnd);
        cx.notify();
    }

    /// Re-present an already warm hidden popup HWND at `anchor` with fresh `prefs` in <15ms.
    pub fn present_warm(
        &mut self,
        prefs: DesktopPrefs,
        anchor: TrayAnchor,
        open_epoch: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prefs = prefs;
        self.anchor = Some(anchor);
        self.edge = anchor.edge;
        self.open_epoch = open_epoch;
        self.dismissed = false;
        self.quit_menu_open = false;
        self.context_picker_agent = None;
        self.was_activated = false;
        self.configuring_window = true;
        self.opened_at = Instant::now();
        self.dismiss_tracker = PopupDismissTracker::new();
        self.last_seen_revision = self.store.revision();

        let snap = self.store.snapshot();
        self.tab = normalize_tab(
            self.tab,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        self.system_is_dark = window_is_dark(window);
        self.palette = self.prefs.resolve_palette(self.system_is_dark);
        self.apply_frosted_theme(window, cx);

        window.focus(&self.focus_handle, cx);
        if window.is_window_active() {
            self.was_activated = true;
        }
        self.schedule_window_placement(false, window, cx);
        self.start_watch_tasks(window, cx);
        cx.notify();
    }

    /// Attach window theme/backdrop, exact anchor bounds, focus, appearance sync, blur-to-hide,
    /// and Windows outside-click defense-in-depth watcher.
    pub fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opened_at = Instant::now();
        self.configuring_window = true;
        self.system_is_dark = window_is_dark(window);
        self.palette = self.prefs.resolve_palette(self.system_is_dark);
        self.apply_frosted_theme(window, cx);
        self.schedule_window_placement(true, window, cx);
        window.focus(&self.focus_handle, cx);
        #[cfg(target_os = "macos")]
        window.activate_window();
        if window.is_window_active() {
            self.was_activated = true;
        }

        self.activation_sub = Some(cx.observe_window_activation(window, |this, window, _cx| {
            if window.is_window_active() {
                this.was_activated = true;
            } else if this.was_activated && !this.configuring_window && !this.dismissed {
                this.dismiss(window);
            }
        }));

        self.appearance_sub = Some(cx.observe_window_appearance(window, |this, window, cx| {
            let dark = window_is_dark(window);
            if this.system_is_dark != dark {
                this.system_is_dark = dark;
                this.palette = this.prefs.resolve_palette(dark);
                this.last_theme_sig = None;
                this.apply_frosted_theme(window, cx);
                clear_popup_root_background(window, cx);
                cx.notify();
            }
        }));

        self.start_watch_tasks(window, cx);
    }

    fn apply_frosted_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        apply_popup_frosted_theme(
            &self.prefs,
            self.system_is_dark,
            &self.palette,
            &mut self.last_theme_sig,
            window,
            cx,
        );
    }

    fn dismiss(&mut self, window: &mut Window) {
        if self.dismissed {
            return;
        }
        self.dismissed = true;
        self.quit_menu_open = false;
        self.context_picker_agent = None;
        self.stop_watch_tasks();
        hide_popup_window(self.popup_hwnd);
        (self.on_dismiss)();
        if !self.keep_warm {
            window.remove_window();
        }
    }

    fn emit(&self, event: TrayEvent) {
        (self.on_event)(event);
    }

    fn copy_endpoint(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.copied_endpoint = true;
        cx.notify();
        self.copy_reset_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.copied_endpoint = false;
                cx.notify();
            });
        }));
    }

    fn select_tab(&mut self, tab: PopoverTab, snap: &TraySnapshot, cx: &mut Context<Self>) {
        let next = normalize_tab(tab, snap.summary.mcp_enabled, snap.summary.skills_enabled);
        if self.tab != next {
            self.tab = next;
            self.quit_menu_open = false;
            self.context_picker_agent = None;
            if next == PopoverTab::Usage
                && snap.quotas.is_empty()
                && !snap.quotas_loading
                && !snap.demo_mode
                && snap.summary.gateway_running
            {
                self.emit(TrayEvent::RefreshQuotas);
            }
            cx.notify();
        }
    }
}

impl Render for TrayPopoverView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let snap = self.store.snapshot();
        let active_tab = normalize_tab(
            self.tab,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        self.tab = active_tab;
        let ui_font_family = cx.theme().font_family.clone();

        let body: AnyElement = match active_tab {
            PopoverTab::Agents => self.render_agents_tab(&snap, cx).into_any_element(),
            PopoverTab::Usage => self.render_usage_tab(&snap, cx).into_any_element(),
            PopoverTab::Requests => self.render_requests_tab(&snap, cx).into_any_element(),
            PopoverTab::Tools => self.render_tools_tab(&snap, cx).into_any_element(),
        };

        let is_windows = cfg!(target_os = "windows");
        let frosted_alpha = popup_surface_alpha(&p, false, is_windows);

        let surface = apply_popup_surface_fill(
            div()
                .id("zenpie-tray-popover-root")
                .relative()
                .track_focus(&self.focus_handle)
                .size_full()
                .rounded(px(16.))
                .overflow_hidden()
                .border_1()
                .border_color(popup_border_color(&p, is_windows))
                .font_family(ui_font_family)
                .text_color(c(p.text_primary))
                .flex()
                .flex_col()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if this.quit_menu_open {
                            this.quit_menu_open = false;
                            cx.notify();
                        }
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        if this.quit_menu_open {
                            this.quit_menu_open = false;
                            cx.notify();
                        } else {
                            this.dismiss(window);
                        }
                        return;
                    }
                    let snap = this.store.snapshot();
                    let tabs = visible_tabs(snap.summary.mcp_enabled, snap.summary.skills_enabled);
                    if let Some(idx) = match ev.keystroke.key.as_str() {
                        "1" => Some(0),
                        "2" => Some(1),
                        "3" => Some(2),
                        "4" => Some(3),
                        _ => None,
                    } && let Some(&t) = tabs.get(idx)
                    {
                        this.select_tab(t, &snap, cx);
                    }
                })),
            &p,
            p.sidebar,
            frosted_alpha,
            is_windows,
        );

        let panel = surface
            .child(self.render_header(&snap, cx))
            .child(self.render_tabs(&snap, cx))
            .child(
                div()
                    .id("tray-popover-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .px(px(16.))
                    .pb(px(10.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .debug_selector(|| "tray-popover-body-content".to_string())
                            .child(body),
                    ),
            )
            .child(self.render_footer(&snap, cx))
            .when(self.quit_menu_open, |d| {
                d.child(self.render_quit_menu_overlay(cx))
            });

        div().size_full().child(panel)
    }
}
