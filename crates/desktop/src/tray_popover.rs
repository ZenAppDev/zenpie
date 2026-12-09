//! Google Material Design 3 System Tray Mini Popover (`440px` wide × `340..500px`)
//! and Right-Click Quick Menu (`248px` wide × `220..340px`).
//!
//! 100% safe Rust GPUI views (`#![forbid(unsafe_code)]`) featuring:
//! - Crisp rounded window compositing across platforms:
//!   - macOS: native frosted vibrancy (`WindowBackgroundAppearance::Blurred`) harmonized with
//!     [`DesktopPrefs`] and [`Palette::resolve`];
//!   - Windows (10 & 11): per-pixel DirectComposition alpha (`WindowBackgroundAppearance::Transparent`)
//!     with `gpui_base::Root`'s default square background cleared to transparent and the implicit
//!     `WS_CAPTION` frame stripped to borderless `WS_POPUP`, eliminating square/8px DWM corner
//!     artifacts outside GPUI's `16px`/`14px` rounded borders;
//! - Material 3 entrance motion (`crate::ui::motion::animate_popover_enter`);
//! - Edge-aware `打开主窗口` placement (`PopoverAnchorEdge::Top` -> top header on macOS;
//!   `PopoverAnchorEdge::Bottom` -> bottom footer beside `退出` on Windows);
//! - Blur-to-hide (`observe_window_activation`) and `Esc`-to-hide without destroying app state;
//! - 3–4 everyday-Chinese Google pill tabs (`AI 工具` / `用量` / `本地服务` / conditional `工具与技能`
//!   which is strictly omitted when both `mcp_enabled` and `skills_enabled` are false).

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::prefs::DesktopPrefs;
use crate::shell::PageId;
use crate::tokens::{Palette, WindowBackdrop, clamp_text_scale};
use crate::tray::{
    OpenButtonPlacement, POPOVER_DEFAULT_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT,
    PopoverAnchorEdge, QUICK_MENU_MAX_HEIGHT, QUICK_MENU_MIN_HEIGHT, TrayAgentItem, TrayEvent,
    TrayQuotaItem, TraySnapshot, TrayStore, format_compact_tokens, format_endpoint_url,
    format_port_label, format_uptime_cn, open_button_placement, tray_gateway_menu_label,
    tray_update_menu_label,
};
use crate::ui::motion::{animate_popover_enter, state_layer_hover};
use crate::ui::{apply_theme_spec, window_background_appearance};

const BRAND_ICON_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");
const BRAND_ICON_DARK_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-dark-64.png");

static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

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

/// Compute adaptive popover height (`340..=500px`) from the current snapshot and initial tab.
pub fn desired_popover_height(snapshot: &TraySnapshot, tab: PopoverTab) -> f32 {
    let raw = match tab {
        PopoverTab::Agents => {
            let rows = snapshot.agents.len().clamp(2, 5) as f32;
            188.0 + rows * 52.0
        }
        PopoverTab::Usage => {
            let quota_rows = snapshot.quotas.len().clamp(1, 4) as f32;
            258.0 + quota_rows * 52.0
        }
        PopoverTab::Gateway => {
            let notice_h = if snapshot.status_notice.is_some() {
                38.0
            } else {
                0.0
            };
            378.0 + notice_h
        }
        PopoverTab::Tools => {
            let mut h = 210.0;
            if snapshot.summary.mcp_enabled {
                h += 88.0 + (snapshot.mcp_servers.len().min(3) as f32) * 32.0;
            }
            if snapshot.summary.skills_enabled {
                h += 76.0;
            }
            h
        }
    };
    if !raw.is_finite() {
        POPOVER_DEFAULT_HEIGHT
    } else {
        raw.clamp(POPOVER_MIN_HEIGHT, POPOVER_MAX_HEIGHT)
    }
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
    edge: PopoverAnchorEdge,
    tab: PopoverTab,
    system_is_dark: bool,
    palette: Palette,
    brand_light: Arc<Image>,
    brand_dark: Arc<Image>,
    focus_handle: FocusHandle,
    copied_endpoint: bool,
    copy_reset_task: Option<Task<()>>,
    quit_menu_open: bool,
    was_activated: bool,
    open_epoch: u64,
    last_seen_revision: u64,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
    activation_sub: Option<Subscription>,
    appearance_sub: Option<Subscription>,
    _sync_watch_task: Option<Task<()>>,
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
        let brand_light = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_LIGHT_PNG.to_vec(),
        ));
        let brand_dark = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_DARK_PNG.to_vec(),
        ));
        let last_seen_revision = store.revision();

        let watch_store = store.clone();
        let sync_watch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let rev = watch_store.revision();
                let keep_going = this
                    .update(cx, |view, cx| {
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
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        }));

        Self {
            store,
            prefs,
            edge,
            tab,
            system_is_dark,
            palette,
            brand_light,
            brand_dark,
            focus_handle: cx.focus_handle(),
            copied_endpoint: false,
            copy_reset_task: None,
            quit_menu_open: false,
            was_activated: false,
            open_epoch,
            last_seen_revision,
            on_event,
            on_dismiss,
            activation_sub: None,
            appearance_sub: None,
            _sync_watch_task: sync_watch_task,
        }
    }

    /// Attach window theme/backdrop, focus, appearance listener, and blur-to-hide listener.
    pub fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        self.palette = self.prefs.resolve_palette(self.system_is_dark);
        self.apply_frosted_theme(window, cx);
        crate::tray::configure_popup_window();
        cx.defer_in(window, |_this, window, cx| {
            clear_popup_root_background(window, cx);
            crate::tray::configure_popup_window();
        });
        window.focus(&self.focus_handle, cx);
        if window.is_window_active() {
            self.was_activated = true;
        }

        self.activation_sub = Some(cx.observe_window_activation(window, |this, window, _cx| {
            if window.is_window_active() {
                this.was_activated = true;
            } else if this.was_activated {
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
                this.apply_frosted_theme(window, cx);
                clear_popup_root_background(window, cx);
                cx.notify();
            }
        }));
    }

    fn apply_frosted_theme(&self, window: &mut Window, cx: &mut Context<Self>) {
        let scale = clamp_text_scale(self.prefs.text_scale);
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
        window.set_rem_size(px(16.0 * scale));
        window.set_background_appearance(window_background_appearance(popover_backdrop(
            &self.palette,
        )));
    }

    fn dismiss(&self, window: &mut Window) {
        (self.on_dismiss)();
        window.remove_window();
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

    fn open_main_button(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, true);
        div()
            .id(id)
            .flex_none()
            .h(px(28.))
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
                c(p.surface_container_high).opacity(if p.is_dark() { 0.72 } else { 0.82 });
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id("tray-header-copy-port")
                        .h(px(26.))
                        .px(px(9.))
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
                        .size(px(26.))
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
            .h(px(46.))
            .w_full()
            .px(px(16.))
            .flex_none()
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
                    .child(img(brand_img).size(px(20.)).rounded(px(5.)))
                    .child(
                        div()
                            .text_size(scaled_rem(15.))
                            .font_weight(weight(600))
                            .line_height(scaled_rem(20.))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .child("ZenPie"),
                    )
                    .child(self.status_dot(self.status_color(snap)))
                    .when(snap.demo_mode, |d| {
                        d.child(
                            div()
                                .text_size(scaled_rem(12.))
                                .text_color(c(p.text_tertiary))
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
        let track_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.68 } else { 0.80 });
        let hover_bg = state_layer_hover(&p, false);
        let snap_clone = snap.clone();

        div().w_full().px(px(14.)).pb(px(10.)).flex_none().child(
            div()
                .w_full()
                .p(px(3.))
                .rounded_full()
                .bg(track_bg)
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
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.select_tab(tab, &s_for_click, cx);
                        }))
                })),
        )
    }

    fn tonal_panel(&self) -> Div {
        let p = self.palette;
        let alpha = if p.is_dark() { 0.72 } else { 0.84 };
        div()
            .w_full()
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
        let hide_accounts = self.prefs.hide_accounts;

        if snap.agents.is_empty() {
            return self
                .tonal_panel()
                .p(px(22.))
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(
                    Icon::new(IconName::Bot)
                        .size(px(20.))
                        .text_color(c(p.text_tertiary)),
                )
                .child(
                    div()
                        .text_size(scaled_rem(13.5))
                        .font_weight(weight(500))
                        .text_color(c(p.text_primary))
                        .child("暂未检测到已接入的 AI 工具"),
                )
                .child(
                    div()
                        .text_size(scaled_rem(12.))
                        .text_color(c(p.text_secondary))
                        .child("打开主窗口可扫描本机 Claude、Codex、OpenCode 等工具"),
                )
                .child(
                    div()
                        .id("tray-agents-empty-open")
                        .mt(px(4.))
                        .px(px(12.))
                        .py(px(5.))
                        .rounded_full()
                        .bg(c(p.primary_container))
                        .cursor_pointer()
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

        let mut list = self.tonal_panel();
        for (idx, agent) in snap.agents.iter().enumerate() {
            list = list.child(self.render_agent_row(idx, agent, hide_accounts, hover_bg, cx));
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(list)
            .child(
                div()
                    .w_full()
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(p.text_tertiary))
                            .child(format!("已发现 {} 个 AI 工具", snap.agents.len())),
                    )
                    .child(
                        div()
                            .id("tray-agents-manage-link")
                            .cursor_pointer()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(p.accent_text))
                            .child("在主窗口管理 →")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                                this.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                                this.dismiss(window);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_agent_row(
        &self,
        idx: usize,
        agent: &TrayAgentItem,
        hide_accounts: bool,
        hover_bg: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let dot_color = if agent.synced { p.ok } else { p.text_tertiary };
        let provider = mask_if_hidden(&agent.provider_badge, hide_accounts);
        let badge_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.82 } else { 0.92 });

        div()
            .id(SharedString::from(format!("tray-agent-row-{idx}")))
            .w_full()
            .min_h(px(48.))
            .px(px(12.))
            .py(px(8.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.hairline).opacity(0.65))
            })
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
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
                    .child(self.status_dot(dot_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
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
                                    .text_size(scaled_rem(12.))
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
                    .max_w(px(210.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .max_w(px(126.))
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(500))
                            .text_color(c(p.text_secondary))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(agent.active_model.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded_full()
                            .bg(badge_bg)
                            .text_size(scaled_rem(11.5))
                            .font_weight(weight(500))
                            .text_color(c(p.text_secondary))
                            .whitespace_nowrap()
                            .child(provider),
                    ),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                this.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                this.dismiss(window);
            }))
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
                .px(px(12.))
                .py(px(11.))
                .when(with_left_border, |d| {
                    d.border_l_1().border_color(c(p.hairline).opacity(0.65))
                })
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(scaled_rem(12.))
                        .line_height(scaled_rem(15.))
                        .text_color(c(p.text_secondary))
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(
                    div()
                        .text_size(scaled_rem(18.))
                        .font_weight(weight(600))
                        .line_height(scaled_rem(22.))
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

        let mut quota_box = self.tonal_panel();
        if snap.quotas.is_empty() {
            quota_box = quota_box.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(18.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(scaled_rem(13.))
                            .font_weight(weight(500))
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
                            .text_color(c(p.text_secondary))
                            .child("点击右侧「刷新」按需获取各模型供应商剩余额度"),
                    ),
            );
        } else {
            for (idx, q) in snap.quotas.iter().enumerate() {
                quota_box = quota_box.child(self.render_quota_row(idx, q, hide_accounts));
            }
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(kpi_strip)
            .child(
                div()
                    .w_full()
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(600))
                            .text_color(c(p.text_primary))
                            .child("模型供应商额度"),
                    )
                    .child(
                        div()
                            .id("tray-usage-refresh-quota")
                            .px(px(8.))
                            .py(px(3.))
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
            .px(px(12.))
            .py(px(10.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.hairline).opacity(0.65))
            })
            .flex()
            .flex_col()
            .gap(px(6.))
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

        let update_label = if snap.checking_updates {
            "正在检查更新…".to_string()
        } else if let Some(ver) = snap.summary.update_version.as_deref() {
            format!("有新版本 v{}", ver.trim().trim_start_matches('v'))
        } else {
            "检查更新".to_string()
        };
        let has_update = snap.summary.update_version.is_some();

        let panel =
            self.tonal_panel()
                // Row 1: Live status + uptime
                .child(
                    div()
                        .w_full()
                        .px(px(14.))
                        .py(px(12.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(self.status_dot(self.status_color(snap)))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .text_size(scaled_rem(13.5))
                                                .font_weight(weight(600))
                                                .text_color(c(p.text_primary))
                                                .child(status_label),
                                        )
                                        .child(
                                            div()
                                                .text_size(scaled_rem(12.))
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
                        .px(px(14.))
                        .py(px(11.))
                        .border_t_1()
                        .border_color(c(p.hairline).opacity(0.65))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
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
                                        .text_color(c(p.text_secondary))
                                        .child("本地接入地址"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_family)
                                        .font_features(TABULAR_NUMS.clone())
                                        .text_size(scaled_rem(12.5))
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
                                        .text_color(c(if has_update {
                                            p.accent_text
                                        } else {
                                            p.text_primary
                                        }))
                                        .child(update_label),
                                ),
                        )
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .text_color(c(p.text_tertiary))
                                .child(if has_update {
                                    "去主窗口更新 →"
                                } else {
                                    "立即检查"
                                }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, _| {
                            if has_update {
                                this.emit(TrayEvent::OpenMainWindow(None));
                                this.dismiss(window);
                            } else {
                                this.emit(TrayEvent::CheckUpdates);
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
            let mut mcp_block = div()
                .w_full()
                .px(px(14.))
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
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
                                .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                                    this.emit(TrayEvent::OpenMainWindow(Some(PageId::Mcp)));
                                    this.dismiss(window);
                                })),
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
                for srv in snap.mcp_servers.iter().take(4) {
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
            .right(px(14.))
            .bottom(px(50.))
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

        let left_status = if let Some(ver) = snap.summary.update_version.as_deref() {
            format!("有新版本 v{}", ver.trim().trim_start_matches('v'))
        } else if snap.summary.gateway_running {
            format!("本地服务运行中 · {port}")
        } else {
            "本地服务已暂停".into()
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
                        .h(px(28.))
                        .px(px(10.))
                        .rounded_full()
                        .when(menu_open, |d| d.bg(c(p.surface_container_high)))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(3.))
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

        div()
            .h(px(44.))
            .w_full()
            .px(px(16.))
            .flex_none()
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
                    .child(self.status_dot(self.status_color(snap)))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(p.text_secondary))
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
                    .id("tray-popover-scroll-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(14.))
                    .pb(px(12.))
                    .child(body),
            )
            .child(self.render_footer(&snap, cx))
            .when(self.quit_menu_open, |d| {
                d.child(self.render_quit_menu_overlay(cx))
            });

        animate_popover_enter(
            div().size_full().child(panel),
            SharedString::from(format!("tray-popover-enter-{}", self.open_epoch)),
            self.prefs.reduce_motion,
        )
    }
}

/// Compute sleek height (`220..=340px`) for the `248px` GPUI-rendered frosted right-click menu.
pub fn desired_quick_menu_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (272.0 * (0.65 + 0.35 * scale)).clamp(QUICK_MENU_MIN_HEIGHT, QUICK_MENU_MAX_HEIGHT)
}

/// Sleek `248px` GPUI-rendered Google Material 3 Frosted Quick Menu for tray right-click.
///
/// Replaces native grey OS context menus with a `14px`-rounded, blurred Material 3 popup styled
/// with the user's exact `Palette`, `ThemePreset`, `AccentPreset`, UI font, `text_scale`,
/// `animate_popover_enter`, and `state_layer_hover` pill rows.
pub struct TrayMenuView {
    store: TrayStore,
    prefs: DesktopPrefs,
    system_is_dark: bool,
    palette: Palette,
    focus_handle: FocusHandle,
    copied_addr: bool,
    copy_reset_task: Option<Task<()>>,
    was_activated: bool,
    open_epoch: u64,
    last_seen_revision: u64,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
    activation_sub: Option<Subscription>,
    appearance_sub: Option<Subscription>,
    _sync_watch_task: Option<Task<()>>,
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
        let watch_store = store.clone();
        let sync_watch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let rev = watch_store.revision();
                let keep_going = this
                    .update(cx, |view, cx| {
                        if view.last_seen_revision != rev {
                            view.last_seen_revision = rev;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        }));

        Self {
            store,
            prefs,
            system_is_dark,
            palette,
            focus_handle: cx.focus_handle(),
            copied_addr: false,
            copy_reset_task: None,
            was_activated: false,
            open_epoch,
            last_seen_revision,
            on_event,
            on_dismiss,
            activation_sub: None,
            appearance_sub: None,
            _sync_watch_task: sync_watch_task,
        }
    }

    /// Attach window backdrop, theme tokens, focus, appearance sync, and blur-to-hide.
    pub fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        self.palette = self.prefs.resolve_palette(self.system_is_dark);
        self.apply_frosted_theme(window, cx);
        crate::tray::configure_popup_window();
        cx.defer_in(window, |_this, window, cx| {
            clear_popup_root_background(window, cx);
            crate::tray::configure_popup_window();
        });
        window.focus(&self.focus_handle, cx);
        if window.is_window_active() {
            self.was_activated = true;
        }

        self.activation_sub = Some(cx.observe_window_activation(window, |this, window, _cx| {
            if window.is_window_active() {
                this.was_activated = true;
            } else if this.was_activated {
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
                this.apply_frosted_theme(window, cx);
                clear_popup_root_background(window, cx);
                cx.notify();
            }
        }));
    }

    fn apply_frosted_theme(&self, window: &mut Window, cx: &mut Context<Self>) {
        let scale = clamp_text_scale(self.prefs.text_scale);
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
        window.set_rem_size(px(16.0 * scale));
        window.set_background_appearance(window_background_appearance(popover_backdrop(
            &self.palette,
        )));
    }

    fn dismiss(&self, window: &mut Window) {
        (self.on_dismiss)();
        window.remove_window();
    }

    fn emit(&self, event: TrayEvent) {
        (self.on_event)(event);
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
        let update_label = tray_update_menu_label(&snap.summary, snap.checking_updates);
        let has_update = snap.summary.update_version.is_some();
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
                        .min_h(px(34.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(primary_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    Icon::new(IconName::LayoutDashboard)
                                        .size(px(14.))
                                        .text_color(c(p.accent_text)),
                                )
                                .child(
                                    div()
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
                        .min_h(px(34.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(c(dot_color)),
                        )
                        .child(
                            div()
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
                        .min_h(px(34.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    Icon::new(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(px(13.))
                                    .text_color(c(if copied { p.ok } else { p.text_secondary })),
                                )
                                .child(
                                    div()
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
                        .min_h(px(34.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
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
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, _| {
                            if has_update {
                                this.emit(TrayEvent::OpenMainWindow(None));
                                this.dismiss(window);
                            } else {
                                this.emit(TrayEvent::CheckUpdates);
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
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(500))
                                .text_color(c(p.text_primary))
                                .whitespace_nowrap()
                                .child("仅退出界面"),
                        )
                        .child(
                            div()
                                .text_size(scaled_rem(11.5))
                                .text_color(c(p.text_secondary))
                                .whitespace_nowrap()
                                .child("保持本地服务在后台运行"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitUiOnly);
                            this.dismiss(window);
                        })),
                )
                .child(
                    div()
                        .id("tray-qmenu-quit-all")
                        .w_full()
                        .min_h(px(34.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .hover(move |d| d.bg(danger_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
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

        animate_popover_enter(
            div().size_full().child(panel),
            SharedString::from(format!("tray-qmenu-enter-{}", self.open_epoch)),
            self.prefs.reduce_motion,
        )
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
    fn adaptive_popover_height_stays_within_340_to_500_bounds() {
        let empty = TraySnapshot::default();
        let demo = TraySnapshot::demo();
        for tab in [
            PopoverTab::Agents,
            PopoverTab::Usage,
            PopoverTab::Gateway,
            PopoverTab::Tools,
        ] {
            let h_empty = desired_popover_height(&empty, tab);
            let h_demo = desired_popover_height(&demo, tab);
            assert!(
                (POPOVER_MIN_HEIGHT..=POPOVER_MAX_HEIGHT).contains(&h_empty),
                "empty {tab:?} height {h_empty} out of bounds"
            );
            assert!(
                (POPOVER_MIN_HEIGHT..=POPOVER_MAX_HEIGHT).contains(&h_demo),
                "demo {tab:?} height {h_demo} out of bounds"
            );
        }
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
        assert!(desired_quick_menu_height(1.25) >= desired_quick_menu_height(0.90));
    }
}
