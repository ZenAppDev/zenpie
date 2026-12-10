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
//! - 3–4 everyday-Chinese Google pill tabs (`AI 工具` / `用量` / `本地服务` / conditional `工具与技能`
//!   which is strictly omitted when both `mcp_enabled` and `skills_enabled` are false).

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::prefs::DesktopPrefs;
use crate::shell::PageId;
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, ThemePreset, WindowBackdrop, clamp_text_scale,
};
use crate::tray::{
    OpenButtonPlacement, POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT,
    PopoverAnchorEdge, PopupDismissDecision, PopupDismissTracker, QUICK_MENU_MAX_HEIGHT,
    QUICK_MENU_MIN_HEIGHT, TRAY_CONTEXT_PRESETS, TrayAgentItem, TrayAnchor, TrayEvent,
    TrayQuotaItem, TraySnapshot, TrayStore, TrayUpdatePhase, compute_popover_placement,
    compute_quick_menu_placement, configure_popup_hwnd_with_bounds, format_compact_tokens,
    format_endpoint_url, format_port_label, format_tray_context_cap, format_uptime_cn,
    hide_popup_window, logical_rect_to_physical, open_button_placement, sample_popup_focus,
    tray_gateway_menu_label, tray_update_action_hint, tray_update_phase_label,
};
use crate::ui::motion::state_layer_hover;
use crate::ui::{apply_theme_spec, window_background_appearance};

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
    /// Local gateway live status, `:3625` one-click copy, pause/resume, and update check.
    Gateway,
    /// MCP & Skills summary — strictly omitted when both `mcp_enabled` and `skills_enabled` are false.
    Tools,
}

impl PopoverTab {
    /// Everyday Chinese display label for the segmented pill tab.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "AI 工具",
            Self::Usage => "用量",
            Self::Gateway => "本地服务",
            Self::Tools => "工具与技能",
        }
    }

    /// Matching Lucide icon from `gpui-kit-assets`.
    pub const fn icon(self) -> IconName {
        match self {
            Self::Agents => IconName::Bot,
            Self::Usage => IconName::ChartPie,
            Self::Gateway => IconName::Globe,
            Self::Tools => IconName::Frame,
        }
    }

    /// Stable element ID suffix.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Usage => "usage",
            Self::Gateway => "gateway",
            Self::Tools => "tools",
        }
    }
}

/// Compute the ordered list of visible mini popover pill tabs.
///
/// Strictly omits [`PopoverTab::Tools`] (`工具与技能`) when BOTH `mcp_enabled` and `skills_enabled`
/// are `false`.
pub fn visible_tabs(mcp_enabled: bool, skills_enabled: bool) -> Vec<PopoverTab> {
    let mut tabs = vec![PopoverTab::Agents, PopoverTab::Usage, PopoverTab::Gateway];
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

/// Frosted Google Material 3 mini popover view rendered inside a `WindowKind::PopUp` window.
pub struct TrayPopoverView {
    store: TrayStore,
    prefs: DesktopPrefs,
    anchor: Option<TrayAnchor>,
    edge: PopoverAnchorEdge,
    tab: PopoverTab,
    agents_page: usize,
    quotas_page: usize,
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
        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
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
        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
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
            let dark = matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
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
        let sig = PopupThemeSig::from_prefs(&self.prefs, self.system_is_dark);
        let scale = clamp_text_scale(self.prefs.text_scale);
        let theme_matches = self.last_theme_sig.as_ref() == Some(&sig)
            && cx.theme().is_dark() == self.palette.is_dark();
        if !theme_matches {
            // Pass `None` for `window` so `apply_theme_spec` updates global theme tokens without
            // applying the main window's `Mica`/`MicaAlt` backdrop to this popup HWND (on Windows
            // GPUI's `Transparent` arm does not clear `DWMWA_SYSTEMBACKDROP_TYPE` once set).
            apply_theme_spec(
                &self.palette,
                self.prefs.ui_font.as_deref(),
                self.prefs.mono_font.as_deref(),
                scale,
                None,
                cx,
            );
            self.last_theme_sig = Some(sig);
        }
        window.set_rem_size(px(16.0 * scale));
        window.set_background_appearance(window_background_appearance(popover_backdrop(
            &self.palette,
        )));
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

    /// Compact inline pagination pill (`‹ 1/N ›`) shown only when a tab has more than one page.
    fn render_pager(
        &self,
        id_prefix: &'static str,
        page: usize,
        total_pages: usize,
        on_prev: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        on_next: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if total_pages <= 1 {
            return None;
        }
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let can_prev = page > 0;
        let can_next = page + 1 < total_pages;
        Some(
            div()
                .flex_none()
                .h(px(22.))
                .px(px(2.))
                .rounded_full()
                .bg(c(p.surface_container_high).opacity(if p.is_dark() { 0.72 } else { 0.88 }))
                .flex()
                .items_center()
                .gap(px(2.))
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-prev")))
                        .debug_selector(move || format!("{id_prefix}-prev"))
                        .size(px(18.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_prev, |d| {
                            d.cursor_pointer().hover(move |h| h.bg(hover_bg))
                        })
                        .when(!can_prev, |d| d.opacity(0.35))
                        .child(
                            Icon::new(IconName::ChevronLeft)
                                .size(px(11.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(on_prev)),
                )
                .child(
                    div()
                        .px(px(4.))
                        .text_size(scaled_rem(11.))
                        .font_weight(weight(500))
                        .font_features(TABULAR_NUMS.clone())
                        .text_color(c(p.text_secondary))
                        .whitespace_nowrap()
                        .child(format!("{}/{}", page + 1, total_pages)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-next")))
                        .debug_selector(move || format!("{id_prefix}-next"))
                        .size(px(18.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_next, |d| {
                            d.cursor_pointer().hover(move |h| h.bg(hover_bg))
                        })
                        .when(!can_next, |d| d.opacity(0.35))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(11.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(on_next)),
                ),
        )
    }

    fn status_dot(&self, color: u32) -> Div {
        div().size(px(7.)).flex_none().rounded_full().bg(c(color))
    }

    fn status_color(&self, snap: &TraySnapshot) -> u32 {
        if snap.gateway_busy {
            self.palette.warn
        } else if snap.summary.gateway_running {
            self.palette.ok
        } else {
            self.palette.text_tertiary
        }
    }

    fn status_pill_label(&self, snap: &TraySnapshot) -> &'static str {
        if snap.gateway_busy {
            "处理中"
        } else if snap.summary.gateway_running {
            "运行中"
        } else {
            "已暂停"
        }
    }

    fn open_main_button(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, true);
        div()
            .id(id)
            .flex_none()
            .h(px(30.))
            .px(px(12.))
            .rounded_full()
            .bg(c(p.primary_container))
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .text_size(scaled_rem(12.5))
                    .font_weight(weight(500))
                    .line_height(scaled_rem(16.))
                    .text_color(c(p.on_primary_container))
                    .whitespace_nowrap()
                    .child("打开主窗口"),
            )
            .child(
                Icon::new(IconName::ArrowRight)
                    .size(px(12.))
                    .text_color(c(p.on_primary_container)),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, _cx| {
                this.emit(TrayEvent::OpenMainWindow(None));
                this.dismiss(window);
            }))
    }

    fn render_header(&self, snap: &TraySnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let brand_img = if p.is_dark() {
            self.brand_dark.clone()
        } else {
            self.brand_light.clone()
        };
        let port = format_port_label(&snap.summary.gateway_addr);
        let url = format_endpoint_url(&snap.summary.gateway_addr);
        let place_open_in_header = open_button_placement(self.edge) == OpenButtonPlacement::Header;
        let status_color = self.status_color(snap);
        let status_pill_bg = c(status_color).opacity(if p.is_dark() { 0.18 } else { 0.12 });

        let right_controls = if place_open_in_header {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id("tray-header-refresh")
                        .size(px(28.))
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .size(px(13.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(TrayEvent::RefreshNow);
                        })),
                )
                .child(self.open_main_button("tray-open-main-header", cx))
        } else {
            let copied = self.copied_endpoint;
            let pill_bg =
                c(p.surface_container_high).opacity(if p.is_dark() { 0.78 } else { 0.88 });
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id("tray-header-copy-port")
                        .h(px(28.))
                        .px(px(10.))
                        .rounded_full()
                        .bg(pill_bg)
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            Icon::new(if copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            })
                            .size(px(12.))
                            .text_color(c(if copied {
                                p.ok
                            } else {
                                p.text_secondary
                            })),
                        )
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .line_height(scaled_rem(16.))
                                .font_features(TABULAR_NUMS.clone())
                                .text_color(c(if copied { p.ok } else { p.text_secondary }))
                                .whitespace_nowrap()
                                .child(if copied {
                                    "已复制".to_string()
                                } else {
                                    port
                                }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.copy_endpoint(url.clone(), cx);
                        })),
                )
                .child(
                    div()
                        .id("tray-header-refresh-bottom")
                        .size(px(28.))
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .size(px(13.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(TrayEvent::RefreshNow);
                        })),
                )
        };

        div()
            .h(px(48.))
            .w_full()
            .px(px(16.))
            .flex_none()
            .debug_selector(|| "tray-popover-header".to_string())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(img(brand_img).size(px(20.)).flex_none().rounded(px(5.)))
                    .child(
                        div()
                            .text_size(scaled_rem(15.))
                            .font_weight(weight(600))
                            .line_height(scaled_rem(20.))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .child("ZenPie"),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(px(22.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(status_pill_bg)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .size(px(6.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(c(status_color)),
                            )
                            .child(
                                div()
                                    .text_size(scaled_rem(11.5))
                                    .font_weight(weight(500))
                                    .line_height(scaled_rem(15.))
                                    .text_color(c(status_color))
                                    .whitespace_nowrap()
                                    .child(self.status_pill_label(snap)),
                            ),
                    )
                    .when(snap.demo_mode, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .h(px(20.))
                                .px(px(6.))
                                .rounded_full()
                                .bg(c(p.surface_container_high).opacity(0.75))
                                .flex()
                                .items_center()
                                .text_size(scaled_rem(11.))
                                .text_color(c(p.text_tertiary))
                                .whitespace_nowrap()
                                .child("演示"),
                        )
                    }),
            )
            .child(right_controls)
    }

    fn render_tabs(&self, snap: &TraySnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let tabs = visible_tabs(snap.summary.mcp_enabled, snap.summary.skills_enabled);
        let active_tab = normalize_tab(
            self.tab,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        let track_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.72 } else { 0.84 });
        let track_border = c(p.hairline).opacity(if p.is_dark() { 0.45 } else { 0.65 });
        let hover_bg = state_layer_hover(&p, false);
        let snap_clone = snap.clone();

        div().w_full().px(px(16.)).pb(px(10.)).flex_none().child(
            div()
                .w_full()
                .h(px(36.))
                .p(px(3.))
                .rounded_full()
                .bg(track_bg)
                .border_1()
                .border_color(track_border)
                .debug_selector(|| "tray-popover-tabs-track".to_string())
                .flex()
                .items_center()
                .gap(px(2.))
                .children(tabs.into_iter().map(move |tab| {
                    let is_active = tab == active_tab;
                    let s_for_click = snap_clone.clone();
                    let fg = if is_active {
                        p.on_primary_container
                    } else {
                        p.text_secondary
                    };
                    div()
                        .id(SharedString::from(format!("tray-tab-{}", tab.key())))
                        .flex_1()
                        .min_w_0()
                        .h(px(28.))
                        .px(px(8.))
                        .rounded_full()
                        .when(is_active, |d| d.bg(c(p.primary_container)))
                        .when(!is_active, |d| d.hover(move |h| h.bg(hover_bg)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.))
                        .child(Icon::new(tab.icon()).size(px(13.)).text_color(c(fg)))
                        .child(
                            div()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(if is_active { 600 } else { 500 }))
                                .line_height(scaled_rem(16.))
                                .text_color(c(fg))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(tab.label()),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.select_tab(tab, &s_for_click, cx);
                        }))
                })),
        )
    }

    fn tonal_panel(&self) -> Div {
        let p = self.palette;
        let alpha = if p.is_dark() { 0.74 } else { 0.88 };
        div()
            .w_full()
            .flex_shrink_0()
            .rounded(px(12.))
            .bg(c(p.canvas).opacity(alpha))
            .border_1()
            .border_color(c(p.hairline).opacity(if p.is_dark() { 0.55 } else { 0.75 }))
            .overflow_hidden()
            .flex()
            .flex_col()
    }

    fn render_agents_tab(&self, snap: &TraySnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let primary_hover = state_layer_hover(&p, true);
        let hide_accounts = self.prefs.hide_accounts;

        if snap.agents.is_empty() {
            return self
                .tonal_panel()
                .px(px(16.))
                .py(px(20.))
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(36.))
                        .rounded_full()
                        .bg(c(p.surface_container_high).opacity(if p.is_dark() {
                            0.72
                        } else {
                            0.90
                        }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Bot)
                                .size(px(18.))
                                .text_color(c(p.text_secondary)),
                        ),
                )
                .child(
                    div()
                        .text_size(scaled_rem(13.5))
                        .font_weight(weight(600))
                        .line_height(scaled_rem(18.))
                        .text_color(c(p.text_primary))
                        .child("暂未检测到已接入的 AI 工具"),
                )
                .child(
                    div()
                        .text_size(scaled_rem(12.))
                        .line_height(scaled_rem(16.))
                        .text_color(c(p.text_secondary))
                        .child("打开主窗口可扫描本机 Claude、Codex、OpenCode 等工具"),
                )
                .child(
                    div()
                        .id("tray-agents-empty-open")
                        .mt(px(4.))
                        .h(px(30.))
                        .px(px(14.))
                        .rounded_full()
                        .bg(c(p.primary_container))
                        .hover(move |d| d.bg(primary_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(scaled_rem(12.5))
                        .font_weight(weight(500))
                        .text_color(c(p.on_primary_container))
                        .child("前往配置 AI 工具")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                            this.dismiss(window);
                        })),
                )
                .into_any_element();
        }

        let (page_agents, page, total_pages) =
            paginate_slice(&snap.agents, self.agents_page, AGENTS_PER_PAGE);
        let base_idx = page * AGENTS_PER_PAGE;
        let mut list = self.tonal_panel();
        for (offset, agent) in page_agents.iter().enumerate() {
            let global_idx = base_idx + offset;
            let ctx_open = self.context_picker_agent.as_deref() == Some(agent.id.as_str());
            list = list.child(self.render_agent_row(
                global_idx,
                offset,
                agent,
                ctx_open,
                hide_accounts,
                hover_bg,
                cx,
            ));
            if ctx_open {
                list = list.child(self.render_agent_context_bar(global_idx, agent, cx));
            }
        }

        let pager = self.render_pager(
            "tray-agents-pager",
            page,
            total_pages,
            move |this, _, _, cx| {
                if this.agents_page > 0 {
                    this.agents_page -= 1;
                    this.context_picker_agent = None;
                    cx.notify();
                }
            },
            move |this, _, _, cx| {
                if this.agents_page + 1 < total_pages {
                    this.agents_page += 1;
                    this.context_picker_agent = None;
                    cx.notify();
                }
            },
            cx,
        );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(list)
            .child(
                div()
                    .w_full()
                    .h(px(22.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .line_height(scaled_rem(16.))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(p.text_tertiary))
                            .child(format!("已发现 {} 个 AI 工具", snap.agents.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when_some(pager, |d, pg| d.child(pg))
                            .child(
                                div()
                                    .id("tray-agents-manage-link")
                                    .cursor_pointer()
                                    .text_size(scaled_rem(12.))
                                    .font_weight(weight(500))
                                    .line_height(scaled_rem(16.))
                                    .text_color(c(p.accent_text))
                                    .child("在主窗口管理 →")
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                                        this.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                                        this.dismiss(window);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_agent_row(
        &self,
        global_idx: usize,
        row_offset: usize,
        agent: &TrayAgentItem,
        ctx_open: bool,
        hide_accounts: bool,
        hover_bg: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let dot_color = if agent.synced { p.ok } else { p.text_tertiary };
        let _provider = mask_if_hidden(&agent.provider_badge, hide_accounts);
        let badge_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.82 } else { 0.92 });
        let ctx_active = ctx_open || agent.context_cap.is_some();
        let ctx_hover = state_layer_hover(&p, ctx_active);
        let ctx_label = match (agent.context_cap, agent.global_context_cap) {
            (Some(cap), _) => format_tray_context_cap(cap),
            (None, Some(gcap)) => format_tray_context_cap(gcap),
            (None, None) => "默认".to_string(),
        };
        let pid_open = agent.id.clone();
        let pid_ctx = agent.id.clone();

        div()
            .id(SharedString::from(format!("tray-agent-row-{global_idx}")))
            .debug_selector(move || format!("tray-agent-row-{global_idx}"))
            .w_full()
            .h(px(44.))
            .flex_shrink_0()
            .px(px(14.))
            .when(row_offset > 0, |d| {
                d.border_t_1().border_color(c(p.hairline).opacity(0.65))
            })
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .id(SharedString::from(format!("tray-agent-open-{global_idx}")))
                    .debug_selector(move || format!("tray-agent-open-{global_idx}"))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(self.status_dot(dot_color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(scaled_rem(13.))
                                            .font_weight(weight(500))
                                            .line_height(scaled_rem(18.))
                                            .text_color(c(p.text_primary))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(agent.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(scaled_rem(11.5))
                                            .line_height(scaled_rem(15.))
                                            .text_color(c(p.text_tertiary))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(if agent.synced {
                                                agent.mode_label.clone()
                                            } else {
                                                "尚未接入".to_string()
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(122.))
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .line_height(scaled_rem(16.))
                            .text_color(c(p.text_secondary))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(agent.active_model.clone()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, _| {
                        this.emit(TrayEvent::OpenAgentInMainWindow(pid_open.clone()));
                        this.dismiss(window);
                    })),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "tray-agent-ctx-pill-{global_idx}"
                    )))
                    .debug_selector(move || format!("tray-agent-ctx-pill-{global_idx}"))
                    .flex_none()
                    .h(px(22.))
                    .px(px(8.))
                    .rounded_full()
                    .bg(if ctx_active {
                        c(p.primary_container)
                    } else {
                        badge_bg
                    })
                    .hover(move |d| d.bg(ctx_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(scaled_rem(11.))
                            .font_weight(weight(if ctx_active { 600 } else { 500 }))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(if ctx_active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            }))
                            .whitespace_nowrap()
                            .child(ctx_label),
                    )
                    .child(
                        Icon::new(if ctx_open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(10.))
                        .text_color(c(if ctx_active {
                            p.on_primary_container
                        } else {
                            p.text_tertiary
                        })),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.context_picker_agent.as_deref() == Some(pid_ctx.as_str()) {
                            this.context_picker_agent = None;
                        } else {
                            this.context_picker_agent = Some(pid_ctx.clone());
                        }
                        cx.notify();
                    })),
            )
    }

    /// Compact single-row (`34px`) inline context preset bar that fits inside the fixed `392px`
    /// popover headroom with zero scrollbars and zero window height change.
    fn render_agent_context_bar(
        &self,
        global_idx: usize,
        agent: &TrayAgentItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let bar_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.62 } else { 0.78 });
        let chip_idle_bg = c(p.canvas).opacity(if p.is_dark() { 0.76 } else { 0.92 });
        let is_default = agent.context_cap.is_none();
        let aid_def = agent.agent_id.clone();

        let mut chips = div().flex_1().min_w_0().flex().items_center().gap(px(4.));
        chips = chips.child(
            div()
                .id(SharedString::from(format!(
                    "tray-agent-ctx-opt-{global_idx}-default"
                )))
                .debug_selector(move || format!("tray-agent-ctx-opt-{global_idx}-default"))
                .h(px(22.))
                .px(px(8.))
                .rounded_full()
                .cursor_pointer()
                .bg(if is_default {
                    c(p.primary_container)
                } else {
                    chip_idle_bg
                })
                .hover(move |d| d.bg(state_layer_hover(&p, is_default)))
                .flex()
                .items_center()
                .child(
                    div()
                        .text_size(scaled_rem(11.))
                        .font_weight(weight(if is_default { 600 } else { 500 }))
                        .text_color(c(if is_default {
                            p.on_primary_container
                        } else {
                            p.text_primary
                        }))
                        .whitespace_nowrap()
                        .child("默认"),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.apply_agent_context_cap(aid_def.clone(), None, cx);
                })),
        );

        for (opt_idx, &(label, tokens)) in TRAY_CONTEXT_PRESETS.iter().enumerate() {
            let selected = agent.context_cap == Some(tokens);
            let aid_p = agent.agent_id.clone();
            chips = chips.child(
                div()
                    .id(SharedString::from(format!(
                        "tray-agent-ctx-opt-{global_idx}-{opt_idx}"
                    )))
                    .debug_selector(move || format!("tray-agent-ctx-opt-{global_idx}-{opt_idx}"))
                    .h(px(22.))
                    .px(px(8.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if selected {
                        c(p.primary_container)
                    } else {
                        chip_idle_bg
                    })
                    .hover(move |d| d.bg(state_layer_hover(&p, selected)))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_size(scaled_rem(11.))
                            .font_weight(weight(if selected { 600 } else { 500 }))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(if selected {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            }))
                            .whitespace_nowrap()
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.apply_agent_context_cap(aid_p.clone(), Some(tokens), cx);
                    })),
            );
        }

        div()
            .id(SharedString::from(format!(
                "tray-agent-ctx-bar-{global_idx}"
            )))
            .debug_selector(move || format!("tray-agent-ctx-bar-{global_idx}"))
            .w_full()
            .h(px(34.))
            .flex_shrink_0()
            .px(px(14.))
            .bg(bar_bg)
            .border_t_1()
            .border_color(c(p.hairline).opacity(0.65))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .text_size(scaled_rem(11.))
                    .text_color(c(p.text_tertiary))
                    .whitespace_nowrap()
                    .child("上下文"),
            )
            .child(chips)
    }

    fn apply_agent_context_cap(
        &mut self,
        agent_id: String,
        cap: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.store.update(|s| {
            for agent in &mut s.agents {
                if agent.agent_id == agent_id {
                    agent.context_cap = cap;
                }
            }
        });
        self.context_picker_agent = None;
        self.emit(TrayEvent::SetAgentContextCap { agent_id, cap });
        cx.notify();
    }

    fn render_usage_tab(&self, snap: &TraySnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let hide_accounts = self.prefs.hide_accounts;
        let latency_text = snap
            .summary
            .avg_latency_ms
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "—".into());

        let kpi_cell = |label: &'static str, val: String, with_left_border: bool| {
            div()
                .flex_1()
                .min_w_0()
                .h(px(56.))
                .px(px(14.))
                .py(px(8.))
                .when(with_left_border, |d| {
                    d.border_l_1().border_color(c(p.hairline).opacity(0.65))
                })
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(scaled_rem(11.5))
                        .line_height(scaled_rem(15.))
                        .text_color(c(p.text_secondary))
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(
                    div()
                        .text_size(scaled_rem(16.))
                        .font_weight(weight(600))
                        .line_height(scaled_rem(20.))
                        .font_features(TABULAR_NUMS.clone())
                        .text_color(c(p.text_primary))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(val),
                )
        };

        let kpi_strip = self.tonal_panel().child(
            div()
                .w_full()
                .flex()
                .items_stretch()
                .child(kpi_cell(
                    "今日请求",
                    snap.summary.today_requests.to_string(),
                    false,
                ))
                .child(kpi_cell(
                    "今日 Token",
                    format_compact_tokens(snap.summary.today_tokens),
                    true,
                ))
                .child(kpi_cell("平均耗时", latency_text, true)),
        );

        let (page_quotas, quota_page, quota_total_pages) =
            paginate_slice(&snap.quotas, self.quotas_page, QUOTAS_PER_PAGE);
        let quota_pager = self.render_pager(
            "tray-quotas-pager",
            quota_page,
            quota_total_pages,
            move |this, _, _, cx| {
                if this.quotas_page > 0 {
                    this.quotas_page -= 1;
                    cx.notify();
                }
            },
            move |this, _, _, cx| {
                if this.quotas_page + 1 < quota_total_pages {
                    this.quotas_page += 1;
                    cx.notify();
                }
            },
            cx,
        );

        let mut quota_box = self.tonal_panel();
        if snap.quotas.is_empty() {
            quota_box = quota_box.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(scaled_rem(13.))
                            .font_weight(weight(500))
                            .line_height(scaled_rem(18.))
                            .text_color(c(p.text_primary))
                            .child(if snap.quotas_loading {
                                "正在查询供应商额度…"
                            } else {
                                "暂无额度进度数据"
                            }),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .line_height(scaled_rem(16.))
                            .text_color(c(p.text_secondary))
                            .child("点击右侧「刷新」按需获取各模型供应商剩余额度"),
                    ),
            );
        } else {
            for (offset, q) in page_quotas.iter().enumerate() {
                quota_box = quota_box.child(self.render_quota_row(offset, q, hide_accounts));
            }
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(kpi_strip)
            .child(
                div()
                    .w_full()
                    .h(px(24.))
                    .mt(px(2.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(600))
                            .line_height(scaled_rem(16.))
                            .text_color(c(p.text_primary))
                            .child("模型供应商额度"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when_some(quota_pager, |d, pg| d.child(pg))
                            .child(
                                div()
                                    .id("tray-usage-refresh-quota")
                                    .h(px(24.))
                                    .px(px(8.))
                                    .rounded_full()
                                    .hover(move |d| d.bg(hover_bg))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        Icon::new(IconName::RefreshCw)
                                            .size(px(12.))
                                            .text_color(c(p.accent_text)),
                                    )
                                    .child(
                                        div()
                                            .text_size(scaled_rem(12.))
                                            .font_weight(weight(500))
                                            .line_height(scaled_rem(16.))
                                            .text_color(c(p.accent_text))
                                            .child(if snap.quotas_loading {
                                                "刷新中…"
                                            } else {
                                                "刷新"
                                            }),
                                    )
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                        this.emit(TrayEvent::RefreshQuotas);
                                    })),
                            ),
                    ),
            )
            .child(quota_box)
    }

    fn render_quota_row(
        &self,
        idx: usize,
        quota: &TrayQuotaItem,
        hide_accounts: bool,
    ) -> impl IntoElement {
        let p = self.palette;
        let label = mask_if_hidden(&quota.label, hide_accounts);
        let pct = quota.used_pct.unwrap_or(0.0).clamp(0.0, 100.0);
        let fill_color = if !quota.healthy || pct >= 90.0 {
            p.error
        } else if pct >= 75.0 {
            p.warn
        } else {
            p.accent
        };

        div()
            .w_full()
            .min_h(px(if quota.used_pct.is_some() { 44. } else { 36. }))
            .flex_shrink_0()
            .px(px(14.))
            .py(px(7.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.hairline).opacity(0.65))
            })
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(5.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(scaled_rem(13.))
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .when_some(quota.reset_hint.clone(), |d, hint| {
                                d.child(
                                    div()
                                        .text_size(scaled_rem(11.5))
                                        .text_color(c(p.text_tertiary))
                                        .whitespace_nowrap()
                                        .child(hint),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(p.text_secondary))
                            .whitespace_nowrap()
                            .child(quota.remaining_text.clone()),
                    ),
            )
            .when(quota.used_pct.is_some(), |d| {
                d.child(
                    div()
                        .w_full()
                        .h(px(6.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(c(p.surface_container_high))
                        .child(
                            div()
                                .h_full()
                                .w(relative(pct / 100.0))
                                .rounded_full()
                                .bg(c(fill_color)),
                        ),
                )
            })
    }

    fn render_gateway_tab(&self, snap: &TraySnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let url = format_endpoint_url(&snap.summary.gateway_addr);
        let url_for_copy = url.clone();
        let mono_family = cx.theme().mono_font_family.clone();
        let copied = self.copied_endpoint;

        let status_label = if snap.gateway_busy {
            if snap.summary.gateway_running {
                "正在暂停本地服务…"
            } else {
                "正在启动本地服务…"
            }
        } else if snap.summary.gateway_running {
            "本地服务运行中"
        } else {
            "本地服务已暂停"
        };

        let meta_caption = if snap.summary.gateway_running {
            format!(
                "已运行 {} · v{}",
                format_uptime_cn(snap.uptime_secs),
                snap.version
            )
        } else {
            format!("v{}", snap.version)
        };

        let toggle_label = if snap.gateway_busy {
            "处理中…"
        } else if snap.summary.gateway_running {
            "暂停服务"
        } else {
            "启动服务"
        };

        let update_label = tray_update_phase_label(&snap.summary, &snap.update_phase);
        let update_hint = tray_update_action_hint(&snap.summary, &snap.update_phase);
        let update_busy = snap.update_phase.is_busy();
        let has_update = snap.summary.update_version.is_some()
            || matches!(
                snap.update_phase,
                TrayUpdatePhase::Downloading { .. }
                    | TrayUpdatePhase::Applying { .. }
                    | TrayUpdatePhase::Ready { .. }
            );

        let panel =
            self.tonal_panel()
                // Row 1: Live status + uptime
                .child(
                    div()
                        .w_full()
                        .min_h(px(60.))
                        .px(px(14.))
                        .py(px(12.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(self.status_dot(self.status_color(snap)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(scaled_rem(13.5))
                                                .font_weight(weight(600))
                                                .line_height(scaled_rem(18.))
                                                .text_color(c(p.text_primary))
                                                .child(status_label),
                                        )
                                        .child(
                                            div()
                                                .text_size(scaled_rem(12.))
                                                .line_height(scaled_rem(16.))
                                                .font_features(TABULAR_NUMS.clone())
                                                .text_color(c(p.text_secondary))
                                                .child(meta_caption),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("tray-gateway-toggle-btn")
                                .flex_none()
                                .h(px(30.))
                                .px(px(12.))
                                .rounded_full()
                                .bg(c(if snap.summary.gateway_running {
                                    p.surface_container_high
                                } else {
                                    p.primary_container
                                }))
                                .hover(move |d| d.bg(hover_bg))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.5))
                                        .font_weight(weight(500))
                                        .text_color(c(if snap.summary.gateway_running {
                                            p.text_primary
                                        } else {
                                            p.on_primary_container
                                        }))
                                        .whitespace_nowrap()
                                        .child(toggle_label),
                                )
                                .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                    this.emit(TrayEvent::ToggleGateway);
                                })),
                        ),
                )
                // Row 2: One-click copy local address
                .child(
                    div()
                        .w_full()
                        .min_h(px(60.))
                        .px(px(14.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c(p.hairline).opacity(0.65))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .line_height(scaled_rem(16.))
                                        .text_color(c(p.text_secondary))
                                        .child("本地接入地址"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_family)
                                        .font_features(TABULAR_NUMS.clone())
                                        .text_size(scaled_rem(12.5))
                                        .line_height(scaled_rem(17.))
                                        .text_color(c(p.text_primary))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(url),
                                ),
                        )
                        .child(
                            div()
                                .id("tray-gateway-copy-btn")
                                .flex_none()
                                .h(px(28.))
                                .px(px(10.))
                                .rounded_full()
                                .bg(c(p.surface_container_high))
                                .hover(move |d| d.bg(hover_bg))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    Icon::new(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(px(12.))
                                    .text_color(c(if copied { p.ok } else { p.text_secondary })),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .font_weight(weight(500))
                                        .text_color(c(if copied { p.ok } else { p.text_primary }))
                                        .whitespace_nowrap()
                                        .child(if copied { "已复制" } else { "复制地址" }),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.copy_endpoint(url_for_copy.clone(), cx);
                                })),
                        ),
                )
                // Row 3: Update check / version hint
                .child(
                    div()
                        .id("tray-gateway-update-row")
                        .w_full()
                        .min_h(px(46.))
                        .px(px(14.))
                        .py(px(11.))
                        .border_t_1()
                        .border_color(c(p.hairline).opacity(0.65))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(Icon::new(IconName::RefreshCw).size(px(13.)).text_color(c(
                                    if has_update {
                                        p.accent_text
                                    } else {
                                        p.text_secondary
                                    },
                                )))
                                .child(
                                    div()
                                        .text_size(scaled_rem(13.))
                                        .font_weight(weight(if has_update { 600 } else { 500 }))
                                        .line_height(scaled_rem(18.))
                                        .text_color(c(if has_update {
                                            p.accent_text
                                        } else {
                                            p.text_primary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(update_label),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(scaled_rem(12.))
                                .text_color(c(if has_update {
                                    p.accent_text
                                } else {
                                    p.text_tertiary
                                }))
                                .whitespace_nowrap()
                                .child(update_hint),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            if !update_busy {
                                this.emit(TrayEvent::UpdateNow);
                            }
                        })),
                );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(panel)
            .when_some(snap.status_notice.clone(), |d, notice| {
                d.child(
                    div()
                        .w_full()
                        .px(px(12.))
                        .py(px(7.))
                        .rounded(px(10.))
                        .bg(c(p.surface_container_high).opacity(0.75))
                        .text_size(scaled_rem(12.))
                        .text_color(c(p.text_secondary))
                        .child(notice),
                )
            })
    }

    fn render_tools_tab(&self, snap: &TraySnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let mut panel = self.tonal_panel();
        let mut has_section = false;

        if snap.summary.mcp_enabled {
            has_section = true;
            let mcp_count = snap.mcp_servers.len();
            let (page_servers, mcp_page, mcp_total_pages) =
                paginate_slice(&snap.mcp_servers, self.mcp_page, MCP_PER_PAGE);
            let mcp_pager = self.render_pager(
                "tray-mcp-pager",
                mcp_page,
                mcp_total_pages,
                move |this, _, _, cx| {
                    if this.mcp_page > 0 {
                        this.mcp_page -= 1;
                        cx.notify();
                    }
                },
                move |this, _, _, cx| {
                    if this.mcp_page + 1 < mcp_total_pages {
                        this.mcp_page += 1;
                        cx.notify();
                    }
                },
                cx,
            );
            let mut mcp_block = div()
                .w_full()
                .px(px(14.))
                .py(px(11.))
                .flex()
                .flex_col()
                .gap(px(7.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .child(
                                    Icon::new(IconName::Network)
                                        .size(px(14.))
                                        .text_color(c(p.accent_text)),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(13.))
                                        .font_weight(weight(600))
                                        .text_color(c(p.text_primary))
                                        .child("MCP 工具"),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .font_features(TABULAR_NUMS.clone())
                                        .text_color(c(p.text_secondary))
                                        .child(format!("已启用 · {mcp_count} 个服务")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when_some(mcp_pager, |d, pg| d.child(pg))
                                .child(
                                    div()
                                        .id("tray-tools-open-mcp")
                                        .px(px(8.))
                                        .py(px(2.))
                                        .rounded_full()
                                        .hover(move |d| d.bg(hover_bg))
                                        .cursor_pointer()
                                        .text_size(scaled_rem(12.))
                                        .font_weight(weight(500))
                                        .text_color(c(p.accent_text))
                                        .child("管理 →")
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, _| {
                                                this.emit(TrayEvent::OpenMainWindow(Some(
                                                    PageId::Mcp,
                                                )));
                                                this.dismiss(window);
                                            },
                                        )),
                                ),
                        ),
                );

            if snap.mcp_servers.is_empty() {
                mcp_block = mcp_block.child(
                    div()
                        .text_size(scaled_rem(12.))
                        .text_color(c(p.text_tertiary))
                        .child("内置联网搜索可用，尚未添加外部 MCP 服务"),
                );
            } else {
                for srv in page_servers {
                    mcp_block = mcp_block.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(self.status_dot(p.ok))
                                    .child(
                                        div()
                                            .text_size(scaled_rem(12.5))
                                            .text_color(c(p.text_primary))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(srv.label.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .max_w(px(160.))
                                    .text_size(scaled_rem(11.5))
                                    .text_color(c(p.text_tertiary))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(srv.id.clone()),
                            ),
                    );
                }
            }
            panel = panel.child(mcp_block);
        }

        if snap.summary.skills_enabled {
            let skills_count = snap.skills_count;
            panel = panel.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(12.))
                    .when(has_section, |d| {
                        d.border_t_1().border_color(c(p.hairline).opacity(0.65))
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                Icon::new(IconName::BookOpen)
                                    .size(px(14.))
                                    .text_color(c(p.accent_text)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_size(scaled_rem(13.))
                                            .font_weight(weight(600))
                                            .text_color(c(p.text_primary))
                                            .child("技能库"),
                                    )
                                    .child(
                                        div()
                                            .text_size(scaled_rem(12.))
                                            .font_features(TABULAR_NUMS.clone())
                                            .text_color(c(p.text_secondary))
                                            .child(format!("已启用 · {skills_count} 项本地技能")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("tray-tools-open-skills")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .hover(move |d| d.bg(hover_bg))
                            .cursor_pointer()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(p.accent_text))
                            .child("管理 →")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                                this.emit(TrayEvent::OpenMainWindow(Some(PageId::Skills)));
                                this.dismiss(window);
                            })),
                    ),
            );
        }

        panel
    }

    fn render_quit_menu_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let danger_hover = c(p.error).opacity(if p.is_dark() { 0.16 } else { 0.10 });
        let bg = c(p.elevated).opacity(if p.is_dark() { 0.97 } else { 0.98 });

        div()
            .id("tray-quit-menu-popover")
            .absolute()
            .right(px(16.))
            .bottom(px(52.))
            .w(px(248.))
            .rounded(px(12.))
            .bg(bg)
            .border_1()
            .border_color(c(p.hairline))
            .shadow_md()
            .p(px(5.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("tray-quit-menu-ui-only")
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(500))
                            .text_color(c(p.text_primary))
                            .child("仅退出界面"),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(11.5))
                            .text_color(c(p.text_secondary))
                            .child("保持本地服务运行，AI 工具不受影响"),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                        this.quit_menu_open = false;
                        this.emit(TrayEvent::QuitUiOnly);
                        this.dismiss(window);
                    })),
            )
            .child(div().h(px(1.)).mx(px(8.)).bg(c(p.hairline).opacity(0.75)))
            .child(
                div()
                    .id("tray-quit-menu-all")
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .hover(move |d| d.bg(danger_hover))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(500))
                            .text_color(c(p.error))
                            .child("全部退出（含本地服务）"),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(11.5))
                            .text_color(c(p.text_secondary))
                            .child("停止本地服务并完全退出 ZenPie"),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                        this.quit_menu_open = false;
                        this.emit(TrayEvent::QuitAll);
                        this.dismiss(window);
                    })),
            )
    }

    fn render_footer(&self, snap: &TraySnapshot, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let danger_hover = c(p.error).opacity(if p.is_dark() { 0.16 } else { 0.10 });
        let place_open_in_footer = open_button_placement(self.edge) == OpenButtonPlacement::Footer;
        let port = format_port_label(&snap.summary.gateway_addr);

        let left_status = match &snap.update_phase {
            TrayUpdatePhase::Downloading { version } => {
                format!("正在下载 v{}…", version.trim().trim_start_matches('v'))
            }
            TrayUpdatePhase::Applying { version } => {
                format!("正在重启更新 v{}…", version.trim().trim_start_matches('v'))
            }
            TrayUpdatePhase::Ready { version } => {
                format!("v{} 已就绪", version.trim().trim_start_matches('v'))
            }
            _ => {
                if let Some(ver) = snap.summary.update_version.as_deref() {
                    format!("有新版本 v{}", ver.trim().trim_start_matches('v'))
                } else if snap.summary.gateway_running {
                    format!("本地服务运行中 · {port}")
                } else {
                    "本地服务已暂停".into()
                }
            }
        };

        let right_actions: Div = if place_open_in_footer {
            // Windows bottom taskbar: `打开主窗口` sits beside a compact `退出 ▾` menu trigger
            // revealing both `仅退出界面` and `全部退出（含本地服务）` without horizontal crowding.
            let menu_open = self.quit_menu_open;
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(self.open_main_button("tray-open-main-footer", cx))
                .child(
                    div()
                        .id("tray-footer-quit-trigger")
                        .flex_none()
                        .h(px(30.))
                        .px(px(10.))
                        .rounded_full()
                        .when(menu_open, |d| d.bg(c(p.surface_container_high)))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(500))
                                .text_color(c(p.text_secondary))
                                .whitespace_nowrap()
                                .child("退出"),
                        )
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(px(11.))
                                .text_color(c(p.text_tertiary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.quit_menu_open = !this.quit_menu_open;
                            cx.notify();
                        })),
                )
        } else {
            // macOS top menu bar: `打开主窗口` is in the top header, leaving ample footer space
            // for direct one-click `仅退出界面` and `全部退出` controls.
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .id("tray-footer-quit-ui")
                        .flex_none()
                        .h(px(28.))
                        .px(px(9.))
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.text_secondary))
                                .whitespace_nowrap()
                                .child("仅退出界面"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitUiOnly);
                            this.dismiss(window);
                        })),
                )
                .child(
                    div()
                        .id("tray-footer-quit-all")
                        .flex_none()
                        .h(px(28.))
                        .px(px(9.))
                        .rounded_full()
                        .hover(move |d| d.bg(danger_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.error))
                                .whitespace_nowrap()
                                .child("全部退出"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitAll);
                            this.dismiss(window);
                        })),
                )
        };

        let footer_bg = c(p.surface_container).opacity(if p.is_dark() { 0.42 } else { 0.56 });
        let has_update = snap.summary.update_version.is_some();

        div()
            .h(px(46.))
            .w_full()
            .px(px(16.))
            .flex_none()
            .debug_selector(|| "tray-popover-footer".to_string())
            .bg(footer_bg)
            .border_t_1()
            .border_color(c(p.hairline).opacity(if p.is_dark() { 0.55 } else { 0.72 }))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(self.status_dot(if has_update {
                        p.accent
                    } else {
                        self.status_color(snap)
                    }))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(if has_update { 500 } else { 400 }))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(if has_update {
                                p.accent_text
                            } else {
                                p.text_secondary
                            }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(left_status),
                    ),
            )
            .child(right_actions)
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
            PopoverTab::Gateway => self.render_gateway_tab(&snap, cx).into_any_element(),
            PopoverTab::Tools => self.render_tools_tab(&snap, cx).into_any_element(),
        };

        let is_windows = cfg!(target_os = "windows");
        let frosted_alpha = popup_surface_alpha(&p, false, is_windows);

        let mut surface = div()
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
                match ev.keystroke.key.as_str() {
                    "1" => {
                        if let Some(&t) = tabs.first() {
                            this.select_tab(t, &snap, cx);
                        }
                    }
                    "2" => {
                        if let Some(&t) = tabs.get(1) {
                            this.select_tab(t, &snap, cx);
                        }
                    }
                    "3" => {
                        if let Some(&t) = tabs.get(2) {
                            this.select_tab(t, &snap, cx);
                        }
                    }
                    "4" => {
                        if let Some(&t) = tabs.get(3) {
                            this.select_tab(t, &snap, cx);
                        }
                    }
                    _ => {}
                }
            }));

        if let Some(grad) = p.shell_gradient {
            surface = surface.bg(linear_gradient(
                grad.angle_deg,
                linear_color_stop(
                    c(grad.start_rgb).opacity(popup_gradient_alpha(grad.start_alpha, is_windows)),
                    0.0,
                ),
                linear_color_stop(
                    c(grad.end_rgb).opacity(popup_gradient_alpha(grad.end_alpha, is_windows)),
                    1.0,
                ),
            ));
        } else {
            surface = surface.bg(c(p.sidebar).opacity(frosted_alpha));
        }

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

/// Compute tight, content-fitted height (`220..=340px`) for the `248px` GPUI-rendered frosted
/// right-click quick menu (`252px` at `1.0x`: 4 single-line rows + divider + 2-line quit row +
/// danger quit row + border/padding, leaving zero bottom gap).
pub fn desired_quick_menu_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (252.0 * (0.72 + 0.28 * scale))
        .round()
        .clamp(QUICK_MENU_MIN_HEIGHT, QUICK_MENU_MAX_HEIGHT)
}

/// Sleek `248px` GPUI-rendered Google Material 3 Frosted Quick Menu for tray right-click.
///
/// Replaces native grey OS context menus with a `14px`-rounded, blurred Material 3 popup styled
/// with the user's exact `Palette`, `ThemePreset`, `AccentPreset`, UI font, `text_scale`,
/// `animate_popover_enter`, and `state_layer_hover` pill rows.
pub struct TrayMenuView {
    store: TrayStore,
    prefs: DesktopPrefs,
    anchor: Option<TrayAnchor>,
    keep_warm: bool,
    system_is_dark: bool,
    palette: Palette,
    last_theme_sig: Option<PopupThemeSig>,
    focus_handle: FocusHandle,
    copied_addr: bool,
    copy_reset_task: Option<Task<()>>,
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

impl std::fmt::Debug for TrayMenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayMenuView")
            .field("system_is_dark", &self.system_is_dark)
            .field("open_epoch", &self.open_epoch)
            .finish_non_exhaustive()
    }
}

impl TrayMenuView {
    /// Construct a new frosted right-click quick menu view bound to [`TrayStore`] and [`DesktopPrefs`].
    pub fn new(
        store: TrayStore,
        prefs: DesktopPrefs,
        open_epoch: u64,
        on_event: PopoverEventCallback,
        on_dismiss: PopoverDismissCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let system_is_dark = prefs.theme_preset.is_dark();
        let palette = prefs.resolve_palette(system_is_dark);
        let last_seen_revision = store.revision();

        Self {
            store,
            prefs,
            anchor: None,
            keep_warm: false,
            system_is_dark,
            palette,
            last_theme_sig: None,
            focus_handle: cx.focus_handle(),
            copied_addr: false,
            copy_reset_task: None,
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

    /// Attach the resolved [`TrayAnchor`] so Windows snaps the borderless menu pixel-accurately
    /// above the taskbar edge, left-aligned with the tray icon.
    pub fn with_anchor(mut self, anchor: TrayAnchor) -> Self {
        self.anchor = Some(anchor);
        self
    }

    /// Keep the quick-menu HWND warm and hidden on dismiss instead of destroying it on Windows.
    pub fn with_keep_warm(mut self, keep_warm: bool) -> Self {
        self.keep_warm = keep_warm;
        self
    }

    fn target_physical_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let anchor = self.anchor?;
        let desired_h = desired_quick_menu_height(self.prefs.text_scale);
        let placed = compute_quick_menu_placement(&anchor, desired_h);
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
        self._sync_watch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let rev = watch_store.revision();
                let keep_going = this
                    .update(cx, |view, cx| {
                        if view.dismissed {
                            return false;
                        }
                        if view.last_seen_revision != rev {
                            view.last_seen_revision = rev;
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

    /// Hide a warm quick menu initiated by `TrayCoordinator::close_popup` without destroying it.
    pub fn hide_warm(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.dismissed = true;
        self.stop_watch_tasks();
        hide_popup_window(self.popup_hwnd);
        cx.notify();
    }

    /// Re-present an already warm hidden quick-menu HWND at `anchor` in <15ms.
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
        self.open_epoch = open_epoch;
        self.dismissed = false;
        self.was_activated = false;
        self.configuring_window = true;
        self.opened_at = Instant::now();
        self.dismiss_tracker = PopupDismissTracker::new();
        self.last_seen_revision = self.store.revision();

        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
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

    /// Attach window backdrop, theme tokens, exact placement, focus, appearance sync, blur-to-hide,
    /// and Windows outside-click defense-in-depth watcher.
    pub fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opened_at = Instant::now();
        self.configuring_window = true;
        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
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
            let dark = matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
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
        let sig = PopupThemeSig::from_prefs(&self.prefs, self.system_is_dark);
        let scale = clamp_text_scale(self.prefs.text_scale);
        let theme_matches = self.last_theme_sig.as_ref() == Some(&sig)
            && cx.theme().is_dark() == self.palette.is_dark();
        if !theme_matches {
            // Pass `None` for `window` so `apply_theme_spec` updates global theme tokens without
            // applying the main window's `Mica`/`MicaAlt` backdrop to this popup HWND.
            apply_theme_spec(
                &self.palette,
                self.prefs.ui_font.as_deref(),
                self.prefs.mono_font.as_deref(),
                scale,
                None,
                cx,
            );
            self.last_theme_sig = Some(sig);
        }
        window.set_rem_size(px(16.0 * scale));
        window.set_background_appearance(window_background_appearance(popover_backdrop(
            &self.palette,
        )));
    }

    fn dismiss(&mut self, window: &mut Window) {
        if self.dismissed {
            return;
        }
        self.dismissed = true;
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

    fn icon_slot(child: impl IntoElement) -> Div {
        div()
            .w(px(16.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(child)
    }

    fn copy_endpoint(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.copied_addr = true;
        cx.notify();
        self.copy_reset_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.copied_addr = false;
                cx.notify();
            });
        }));
    }
}

impl Render for TrayMenuView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let snap = self.store.snapshot();
        let ui_font_family = cx.theme().font_family.clone();
        let hover_bg = state_layer_hover(&p, false);
        let primary_hover = state_layer_hover(&p, true);
        let danger_hover = c(p.error).opacity(if p.is_dark() { 0.16 } else { 0.10 });
        let url = format_endpoint_url(&snap.summary.gateway_addr);
        let port = format_port_label(&snap.summary.gateway_addr);
        let gateway_label = tray_gateway_menu_label(&snap.summary, snap.gateway_busy);
        let update_label = tray_update_phase_label(&snap.summary, &snap.update_phase);
        let update_busy = snap.update_phase.is_busy();
        let has_update = snap.summary.update_version.is_some()
            || matches!(
                snap.update_phase,
                TrayUpdatePhase::Downloading { .. }
                    | TrayUpdatePhase::Applying { .. }
                    | TrayUpdatePhase::Ready { .. }
            );
        let copied = self.copied_addr;
        let dot_color = if snap.gateway_busy {
            p.warn
        } else if snap.summary.gateway_running {
            p.ok
        } else {
            p.text_tertiary
        };
        let is_windows = cfg!(target_os = "windows");
        let frosted_alpha = popup_surface_alpha(&p, true, is_windows);

        let mut surface = div()
            .id("zenpie-tray-quick-menu-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .rounded(px(14.))
            .overflow_hidden()
            .border_1()
            .border_color(popup_border_color(&p, is_windows))
            .p(px(6.))
            .font_family(ui_font_family)
            .text_color(c(p.text_primary))
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, _| {
                if ev.keystroke.key == "escape" {
                    this.dismiss(window);
                }
            }));

        if let Some(grad) = p.shell_gradient {
            surface = surface.bg(linear_gradient(
                grad.angle_deg,
                linear_color_stop(
                    c(grad.start_rgb).opacity(popup_gradient_alpha(grad.start_alpha, is_windows)),
                    0.0,
                ),
                linear_color_stop(
                    c(grad.end_rgb).opacity(popup_gradient_alpha(grad.end_alpha, is_windows)),
                    1.0,
                ),
            ));
        } else {
            surface = surface.bg(c(p.elevated).opacity(frosted_alpha));
        }

        let panel =
            surface
                .child(
                    div()
                        .id("tray-qmenu-open-main")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(primary_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(Self::icon_slot(
                                    Icon::new(IconName::LayoutDashboard)
                                        .size(px(14.))
                                        .text_color(c(p.accent_text)),
                                ))
                                .child(
                                    div()
                                        .debug_selector(|| "tray-qmenu-label-0".to_string())
                                        .text_size(scaled_rem(13.))
                                        .font_weight(weight(600))
                                        .text_color(c(p.text_primary))
                                        .whitespace_nowrap()
                                        .child("打开 ZenPie 主窗口"),
                                ),
                        )
                        .child(
                            Icon::new(IconName::ArrowRight)
                                .size(px(12.))
                                .text_color(c(p.text_tertiary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::OpenMainWindow(None));
                            this.dismiss(window);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-gateway")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(c(dot_color)),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "tray-qmenu-label-1".to_string())
                                .flex_1()
                                .min_w_0()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(500))
                                .font_features(TABULAR_NUMS.clone())
                                .text_color(c(p.text_primary))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(gateway_label),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(TrayEvent::ToggleGateway);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-copy-addr")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(Self::icon_slot(
                                    Icon::new(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(px(13.))
                                    .text_color(c(if copied { p.ok } else { p.text_secondary })),
                                ))
                                .child(
                                    div()
                                        .debug_selector(|| "tray-qmenu-label-2".to_string())
                                        .text_size(scaled_rem(12.5))
                                        .font_weight(weight(500))
                                        .text_color(c(if copied { p.ok } else { p.text_primary }))
                                        .whitespace_nowrap()
                                        .child(if copied {
                                            "已复制服务地址"
                                        } else {
                                            "复制服务地址"
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(scaled_rem(11.5))
                                .font_features(TABULAR_NUMS.clone())
                                .text_color(c(p.text_tertiary))
                                .whitespace_nowrap()
                                .child(port),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.copy_endpoint(url.clone(), cx);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-update")
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            Icon::new(IconName::RefreshCw).size(px(13.)).text_color(c(
                                if has_update {
                                    p.accent_text
                                } else {
                                    p.text_secondary
                                },
                            )),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "tray-qmenu-label-3".to_string())
                                .flex_1()
                                .min_w_0()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(if has_update { 600 } else { 500 }))
                                .text_color(c(if has_update {
                                    p.accent_text
                                } else {
                                    p.text_primary
                                }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(update_label),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            if !update_busy {
                                this.emit(TrayEvent::UpdateNow);
                            }
                        })),
                )
                .child(
                    div()
                        .h(px(1.))
                        .mx(px(8.))
                        .my(px(4.))
                        .flex_none()
                        .bg(c(p.hairline).opacity(if p.is_dark() { 0.70 } else { 0.85 })),
                )
                .child(
                    div()
                        .id("tray-qmenu-quit-ui")
                        .w_full()
                        .min_h(px(46.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            Icon::new(IconName::EyeOff)
                                .size(px(13.))
                                .text_color(c(p.text_secondary)),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .debug_selector(|| "tray-qmenu-label-4".to_string())
                                        .text_size(scaled_rem(12.5))
                                        .font_weight(weight(500))
                                        .line_height(scaled_rem(17.))
                                        .text_color(c(p.text_primary))
                                        .whitespace_nowrap()
                                        .child("仅退出界面"),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(11.5))
                                        .line_height(scaled_rem(15.))
                                        .text_color(c(p.text_secondary))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child("保持本地服务在后台运行"),
                                ),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitUiOnly);
                            this.dismiss(window);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-quit-all")
                        .debug_selector(|| "tray-qmenu-last-row".to_string())
                        .w_full()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(danger_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(Self::icon_slot(
                            Icon::new(IconName::Close)
                                .size(px(13.))
                                .text_color(c(p.error)),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "tray-qmenu-label-5".to_string())
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(500))
                                .text_color(c(p.error))
                                .whitespace_nowrap()
                                .child("全部退出（含本地服务）"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitAll);
                            this.dismiss(window);
                        })),
                );

        div().size_full().child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::{AccentPreset, ThemePreset};

    #[core::prelude::v1::test]
    fn strictly_omits_tools_tab_when_both_mcp_and_skills_disabled() {
        let none = visible_tabs(false, false);
        assert_eq!(
            none,
            vec![PopoverTab::Agents, PopoverTab::Usage, PopoverTab::Gateway]
        );
        assert!(!none.contains(&PopoverTab::Tools));
        assert_eq!(
            normalize_tab(PopoverTab::Tools, false, false),
            PopoverTab::Agents
        );

        let mcp_only = visible_tabs(true, false);
        assert_eq!(mcp_only.len(), 4);
        assert!(mcp_only.contains(&PopoverTab::Tools));
        assert_eq!(
            normalize_tab(PopoverTab::Tools, true, false),
            PopoverTab::Tools
        );

        let skills_only = visible_tabs(false, true);
        assert_eq!(skills_only.len(), 4);
        assert!(skills_only.contains(&PopoverTab::Tools));

        let both = visible_tabs(true, true);
        assert_eq!(both.len(), 4);
    }

    #[core::prelude::v1::test]
    fn edge_aware_open_button_follows_platform_tray_edge() {
        assert_eq!(
            open_button_placement(PopoverAnchorEdge::Top),
            OpenButtonPlacement::Header
        );
        assert_eq!(
            open_button_placement(PopoverAnchorEdge::Bottom),
            OpenButtonPlacement::Footer
        );
    }

    #[core::prelude::v1::test]
    fn fixed_popover_height_is_invariant_across_tabs_and_item_counts() {
        let empty = TraySnapshot::default();
        let demo = TraySnapshot::demo();
        let expected = fixed_popover_height(1.0);
        assert_eq!(expected, POPOVER_FIXED_HEIGHT);

        for tab in [
            PopoverTab::Agents,
            PopoverTab::Usage,
            PopoverTab::Gateway,
            PopoverTab::Tools,
        ] {
            assert_eq!(desired_popover_height(&empty, tab), expected);
            assert_eq!(desired_popover_height(&demo, tab), expected);
        }

        // Text scaling grows monotonically without exceeding bounds.
        assert!(fixed_popover_height(1.25) > fixed_popover_height(1.0));
        assert!(fixed_popover_height(0.90) < fixed_popover_height(1.0));
        for scale in [0.80_f32, 0.90, 1.0, 1.15, 1.25, 1.50] {
            let h = fixed_popover_height(scale);
            assert!((POPOVER_MIN_HEIGHT..=POPOVER_MAX_HEIGHT).contains(&h));
        }
    }

    #[core::prelude::v1::test]
    fn paginate_slice_clamps_pages_and_chunks_cleanly() {
        let empty: &[i32] = &[];
        assert_eq!(paginate_slice(empty, 0, 4), (empty, 0, 1));
        assert_eq!(paginate_slice(empty, 9, 4), (empty, 0, 1));

        let items: Vec<i32> = (0..10).collect();
        assert_eq!(paginate_slice(&items, 0, 4), (&[0, 1, 2, 3][..], 0, 3));
        assert_eq!(paginate_slice(&items, 1, 4), (&[4, 5, 6, 7][..], 1, 3));
        assert_eq!(paginate_slice(&items, 2, 4), (&[8, 9][..], 2, 3));
        assert_eq!(paginate_slice(&items, 99, 4), (&[8, 9][..], 2, 3));
    }

    #[core::prelude::v1::test]
    fn popover_backdrop_uses_transparent_on_windows_and_vibrancy_on_macos() {
        let solid_light = Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
        let solid_dark = Palette::for_preset(ThemePreset::GoogleDark, AccentPreset::Indigo);
        let frosted_light =
            Palette::for_preset(ThemePreset::FrostedLight, AccentPreset::GoogleBlue);
        let frosted_dark = Palette::for_preset(ThemePreset::FrostedObsidian, AccentPreset::Indigo);
        let aurora = Palette::for_preset(ThemePreset::AuroraGlass, AccentPreset::Indigo);
        let mist = Palette::for_preset(ThemePreset::MistGradient, AccentPreset::Teal);

        // Windows always uses per-pixel Transparent to eliminate DWM square/8px corner artifacts
        // across every solid, Mica, MicaAlt, and gradient theme preset.
        for palette in [
            solid_light,
            solid_dark,
            frosted_light,
            frosted_dark,
            aurora,
            mist,
        ] {
            assert_eq!(
                popover_backdrop_for_os(&palette, true),
                WindowBackdrop::Transparent
            );
            assert!(popup_surface_alpha(&palette, false, true) >= 0.90);
            assert!(popup_surface_alpha(&palette, true, true) >= 0.90);
            assert!(popup_gradient_alpha(0.84, true) >= 0.92);
        }

        // macOS preserves native vibrant blur/backdrop selection.
        assert_eq!(
            popover_backdrop_for_os(&solid_light, false),
            WindowBackdrop::Blurred
        );
        assert_eq!(
            popover_backdrop_for_os(&frosted_light, false),
            WindowBackdrop::Mica
        );
        assert_eq!(
            popover_backdrop_for_os(&frosted_dark, false),
            WindowBackdrop::MicaAlt
        );
        assert_eq!(
            popover_backdrop_for_os(&aurora, false),
            WindowBackdrop::Blurred
        );
        assert!((popup_gradient_alpha(0.84, false) - 0.84).abs() < 1e-6);

        // Compile-target wrapper matches cfg!(target_os = "windows").
        assert_eq!(
            popover_backdrop(&frosted_dark),
            popover_backdrop_for_os(&frosted_dark, cfg!(target_os = "windows"))
        );
    }

    #[core::prelude::v1::test]
    fn masks_account_strings_when_privacy_enabled() {
        assert_eq!(
            mask_if_hidden("alice@example.com", false),
            "alice@example.com"
        );
        assert_eq!(
            mask_if_hidden("alice@example.com", true),
            "al•••@example.com"
        );
        assert_eq!(mask_if_hidden("Anthropic", true), "An••••ic");
        assert_eq!(mask_if_hidden("Zed", true), "••••");
    }

    #[core::prelude::v1::test]
    fn quick_menu_height_scales_smoothly_within_bounds() {
        for scale in [0.90_f32, 1.0, 1.15, 1.25] {
            let h = desired_quick_menu_height(scale);
            assert!(
                (QUICK_MENU_MIN_HEIGHT..=QUICK_MENU_MAX_HEIGHT).contains(&h),
                "quick menu height {h} out of bounds for scale {scale}"
            );
        }
        assert_eq!(desired_quick_menu_height(1.0), 252.0);
        assert!(desired_quick_menu_height(1.25) >= desired_quick_menu_height(0.90));
    }

    #[core::prelude::v1::test]
    fn visual_popover_tabs_align_cleanly_with_zero_empty_bottom_void() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use gpui_kit::{TestAppContext, VisualTestContext};

        use crate::tray::{POPOVER_WIDTH, QUICK_MENU_WIDTH};

        let cases: Vec<(&str, TraySnapshot, PopoverTab)> = vec![
            ("agents-empty", TraySnapshot::default(), PopoverTab::Agents),
            (
                "agents-1",
                {
                    let mut s = TraySnapshot::demo();
                    s.agents.truncate(1);
                    s
                },
                PopoverTab::Agents,
            ),
            (
                "agents-2",
                {
                    let mut s = TraySnapshot::demo();
                    s.agents.truncate(2);
                    s
                },
                PopoverTab::Agents,
            ),
            ("agents-demo-3", TraySnapshot::demo(), PopoverTab::Agents),
            ("usage-demo", TraySnapshot::demo(), PopoverTab::Usage),
            ("gateway-plain", TraySnapshot::demo(), PopoverTab::Gateway),
            (
                "gateway-notice",
                {
                    let mut s = TraySnapshot::demo();
                    s.status_notice = Some("当前已是最新版本".into());
                    s
                },
                PopoverTab::Gateway,
            ),
            ("tools-demo", TraySnapshot::demo(), PopoverTab::Tools),
        ];

        for (label, snap, tab) in cases {
            let desired_h = desired_popover_height(&snap, tab);
            gpui_kit::run_test(
                1,
                &[],
                0,
                &mut |dispatcher, _seed| {
                    let mut cx = TestAppContext::build(dispatcher.clone(), None);
                    cx.update(gpui_kit::component::init);
                    let store = TrayStore::new(snap.clone());
                    let prefs = DesktopPrefs {
                        reduce_motion: true,
                        ..DesktopPrefs::default()
                    };
                    let dismiss_count = Arc::new(AtomicUsize::new(0));
                    let dismiss_cb = dismiss_count.clone();
                    let window_handle = cx.open_window(
                        gpui_kit::size(px(POPOVER_WIDTH), px(desired_h)),
                        move |window, cx| {
                            let mut v = TrayPopoverView::new(
                                store,
                                prefs,
                                PopoverAnchorEdge::Bottom,
                                1,
                                Arc::new(|_| {}),
                                Arc::new(move || {
                                    dismiss_cb.fetch_add(1, Ordering::SeqCst);
                                }),
                                cx,
                            );
                            v.tab = tab;
                            v.observe_window(window, cx);
                            v
                        },
                    );
                    let mut vcx = VisualTestContext::from_window(window_handle.into(), &cx);
                    vcx.run_until_parked();
                    vcx.update(|window, cx| {
                        _ = window.draw(cx);
                    });

                    let tabs_b = vcx
                        .debug_bounds("tray-popover-tabs-track")
                        .expect("tabs track bounds");
                    let body_b = vcx
                        .debug_bounds("tray-popover-body-content")
                        .expect("body content bounds");
                    let footer_b = vcx
                        .debug_bounds("tray-popover-footer")
                        .expect("footer bounds");

                    // Horizontal alignment: tabs track and body content share exact 16px outer gutter.
                    assert!(
                        (f32::from(tabs_b.origin.x) - f32::from(body_b.origin.x)).abs() <= 0.5,
                        "{label}: tabs left {:?} != body left {:?}",
                        tabs_b.origin.x,
                        body_b.origin.x
                    );
                    assert!(
                        (f32::from(tabs_b.right()) - f32::from(body_b.right())).abs() <= 0.5,
                        "{label}: tabs right {:?} != body right {:?}",
                        tabs_b.right(),
                        body_b.right()
                    );

                    // Footer sits flush at the bottom of the fixed-height rounded card (1px outer border).
                    assert!(
                        (f32::from(footer_b.bottom()) - (desired_h - 1.0)).abs() <= 2.0,
                        "{label}: footer bottom {:?} not flush with card height {desired_h}",
                        footer_b.bottom()
                    );

                    // Zero clipping / zero scrollbar: body fits strictly above the footer inside
                    // the fixed height across every tab without overflow.
                    assert!(
                        body_b.bottom() <= footer_b.origin.y,
                        "{label}: body bottom {:?} overflowed past footer top {:?} (fixed_h={desired_h})",
                        body_b.bottom(),
                        footer_b.origin.y
                    );

                    // Escape dismisses idempotently (on_dismiss called once).
                    vcx.simulate_keystrokes("escape");
                    vcx.run_until_parked();
                    assert_eq!(
                        dismiss_count.load(Ordering::SeqCst),
                        1,
                        "{label}: Escape must invoke on_dismiss exactly once"
                    );
                },
                None,
            );
        }

        // Also inspect right-click Quick Menu alignment & tight height.
        let qmenu_h = desired_quick_menu_height(1.0);
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                cx.update(gpui_kit::component::init);
                let store = TrayStore::new(TraySnapshot::demo());
                let prefs = DesktopPrefs {
                    reduce_motion: true,
                    ..DesktopPrefs::default()
                };
                let dismiss_count = Arc::new(AtomicUsize::new(0));
                let dismiss_cb = dismiss_count.clone();
                let window_handle = cx.open_window(
                    gpui_kit::size(px(QUICK_MENU_WIDTH), px(qmenu_h)),
                    move |window, cx| {
                        let mut v = TrayMenuView::new(
                            store,
                            prefs,
                            1,
                            Arc::new(|_| {}),
                            Arc::new(move || {
                                dismiss_cb.fetch_add(1, Ordering::SeqCst);
                            }),
                            cx,
                        );
                        v.observe_window(window, cx);
                        v
                    },
                );
                let mut vcx = VisualTestContext::from_window(window_handle.into(), &cx);
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    _ = window.draw(cx);
                });

                let xs: Vec<f32> = [
                    "tray-qmenu-label-0",
                    "tray-qmenu-label-1",
                    "tray-qmenu-label-2",
                    "tray-qmenu-label-3",
                    "tray-qmenu-label-4",
                    "tray-qmenu-label-5",
                ]
                .into_iter()
                .map(|sel| {
                    f32::from(
                        vcx.debug_bounds(sel)
                            .unwrap_or_else(|| panic!("missing {sel}"))
                            .origin
                            .x,
                    )
                })
                .collect();
                let min_x = xs.iter().copied().fold(f32::INFINITY, f32::min);
                let max_x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                assert!(
                    (max_x - min_x) <= 0.5,
                    "quick menu row labels must share one vertical axis, got xs={xs:?}"
                );

                let last_row = vcx
                    .debug_bounds("tray-qmenu-last-row")
                    .expect("last quick menu row");
                let bottom_pad = qmenu_h - f32::from(last_row.bottom());
                assert!(
                    (4.0..=14.0).contains(&bottom_pad),
                    "quick menu bottom pad should be tight 4..=14px, got {bottom_pad:.1}px \
                     (qmenu_h={qmenu_h}, last_bottom={:?})",
                    last_row.bottom()
                );

                vcx.simulate_keystrokes("escape");
                vcx.run_until_parked();
                assert_eq!(dismiss_count.load(Ordering::SeqCst), 1);
            },
            None,
        );

        // Pagination test: 10 AI tools inside fixed-height popover paginate cleanly (4 per page)
        // with zero scrollbars and zero overflow past the footer.
        let mut many_agents = TraySnapshot::demo();
        many_agents.agents = (0..10)
            .map(|i| TrayAgentItem {
                id: format!("agent-{i}"),
                agent_id: format!("{i}"),
                name: format!("AI Tool {i}"),
                active_model: "claude-sonnet-4".into(),
                provider_badge: "Anthropic".into(),
                synced: true,
                mode_label: "合并共管".into(),
                context_cap: None,
                global_context_cap: Some(524_288),
            })
            .collect();
        let fixed_h = fixed_popover_height(1.0);
        let captured_events = Arc::new(std::sync::Mutex::new(Vec::<TrayEvent>::new()));
        let captured_events_c = Arc::clone(&captured_events);
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                cx.update(gpui_kit::component::init);
                let store = TrayStore::new(many_agents.clone());
                let prefs = DesktopPrefs {
                    reduce_motion: true,
                    ..DesktopPrefs::default()
                };
                let events_cb = Arc::clone(&captured_events_c);
                let window_handle = cx.open_window(
                    gpui_kit::size(px(POPOVER_WIDTH), px(fixed_h)),
                    move |window, cx| {
                        let mut v = TrayPopoverView::new(
                            store,
                            prefs,
                            PopoverAnchorEdge::Bottom,
                            1,
                            Arc::new(move |ev| {
                                events_cb.lock().expect("lock").push(ev);
                            }),
                            Arc::new(|| {}),
                            cx,
                        );
                        v.observe_window(window, cx);
                        v
                    },
                );
                let mut vcx = VisualTestContext::from_window(window_handle.into(), &cx);
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    _ = window.draw(cx);
                });
                assert!(vcx.debug_bounds("tray-agent-row-0").is_some());
                assert!(vcx.debug_bounds("tray-agent-row-3").is_some());
                assert!(
                    vcx.debug_bounds("tray-agent-row-4").is_none(),
                    "page 1 must render strictly 4 rows with zero scrolling"
                );
                let body_b = vcx
                    .debug_bounds("tray-popover-body-content")
                    .expect("body bounds");
                let footer_b = vcx
                    .debug_bounds("tray-popover-footer")
                    .expect("footer bounds");
                assert!(body_b.bottom() <= footer_b.origin.y);

                // Click context pill on the 4th (bottom) row: inline preset bar must fit inside
                // fixed popover bounds without overflowing the footer or resizing the window.
                let ctx_pill_3 = vcx
                    .debug_bounds("tray-agent-ctx-pill-3")
                    .expect("context pill on row 3");
                vcx.simulate_click(ctx_pill_3.center(), gpui_kit::Modifiers::none());
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    _ = window.draw(cx);
                });
                let bar_3 = vcx
                    .debug_bounds("tray-agent-ctx-bar-3")
                    .expect("inline context bar on row 3");
                let body_with_bar = vcx
                    .debug_bounds("tray-popover-body-content")
                    .expect("body bounds with bar");
                let footer_with_bar = vcx
                    .debug_bounds("tray-popover-footer")
                    .expect("footer bounds with bar");
                assert!(
                    bar_3.bottom() <= footer_with_bar.origin.y
                        && body_with_bar.bottom() <= footer_with_bar.origin.y,
                    "inline context preset bar must fit inside fixed popover headroom without scrollbars: bar={bar_3:?}, body={body_with_bar:?}, footer={footer_with_bar:?}"
                );

                // Click 256K preset chip (index 2): emits SetAgentContextCap and closes the bar.
                let opt_256k = vcx
                    .debug_bounds("tray-agent-ctx-opt-3-2")
                    .expect("256K preset chip");
                vcx.simulate_click(opt_256k.center(), gpui_kit::Modifiers::none());
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    _ = window.draw(cx);
                });
                assert!(vcx.debug_bounds("tray-agent-ctx-bar-3").is_none());
                assert_eq!(
                    captured_events.lock().expect("lock").last(),
                    Some(&TrayEvent::SetAgentContextCap {
                        agent_id: "3".into(),
                        cap: Some(262_144),
                    })
                );

                let next_btn = vcx
                    .debug_bounds("tray-agents-pager-next")
                    .expect("next page button");
                vcx.simulate_click(next_btn.center(), gpui_kit::Modifiers::none());
                vcx.run_until_parked();
                vcx.update(|window, cx| {
                    _ = window.draw(cx);
                });
                assert!(
                    vcx.debug_bounds("tray-agent-row-4").is_some(),
                    "page 2 must display agent row 4 after clicking next pager button"
                );
                assert!(vcx.debug_bounds("tray-agent-row-0").is_none());

                // Clicking an agent name opens main window focused on that specific agent.
                let open_row_4 = vcx
                    .debug_bounds("tray-agent-open-4")
                    .expect("agent row 4 open hit area");
                vcx.simulate_click(open_row_4.center(), gpui_kit::Modifiers::none());
                vcx.run_until_parked();
                assert_eq!(
                    captured_events.lock().expect("lock").last(),
                    Some(&TrayEvent::OpenAgentInMainWindow("agent-4".into()))
                );
            },
            None,
        );
    }
}
