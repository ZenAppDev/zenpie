//! `desktop::ui`: Google Material Design 3 GPUI rendering shell & theme engine.
//!
//! Renders the outer tinted chrome (`surface_shell`), single-line TopBar, 2-level collapsible
//! Navigation Drawer (`228px` / `64px`), elevated rounded inner workspace sheet (`16px` radius,
//! `surface_canvas`), and Material 3 Expressive motion transitions while keeping pure layout
//! state in [`crate::shell`] and [`crate::tokens`].

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Theme, ThemeMode as KitThemeMode, ThemeTokens, TitleBar,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_decl::{DeclNode, LoadMode};

use crate::federation::{InstanceScope, zone_label};
use crate::pages::{
    Card, Control, DashboardPage, DeclRender, Detail, Drawer, FormSettingsPage, GridCardsPage,
    MasterDetailPage, PageContent, Status, decl_render, demo_capabilities, demo_page,
};
use crate::prefs::DesktopPrefs;
use crate::shell::{
    CapabilityPlugin, NavGroup, NavGroupId, NavItem, NavModel, NavNode, NavSection, PageId,
    PluginTab, SettingsSection, template_for, title_for,
};
use crate::tokens::{
    AccentPreset, AppearanceMode, DEFAULT_TEXT_SCALE, Palette, TEXT_SCALE_STEPS, ThemeMode,
    ThemePreset, WindowBackdrop, clamp_text_scale, fonts, format_text_scale, grid_columns,
    sidebar_collapsed, size, step_text_scale, type_scale,
};

mod agents;
mod components;
mod flow_canvas;
mod font_store;
mod hub_drawer;
mod key_sheet;
mod matrix;
mod models;
mod overlays;
mod overview;
mod plugins;
mod protocol;
mod settings;
mod state;
mod usage;

/// Reusable Google Material 3 Expressive GPUI motion helpers exported for pages and tray popover.
pub mod motion {
    pub use super::components::{
        animate_page_enter, animate_popover_enter, animate_rail_width, animate_sheet_enter,
        animate_subnav_reveal, m3_ease_out, state_layer_hover,
    };
}

/// Preserve `hub_drawer.rs` import path `super::live::format_synced_ago` untouched.
mod live {
    pub(super) use super::state::format_synced_ago;
}

use components::{
    animate_page_enter, animate_rail_width, animate_sheet_enter, animate_subnav_reveal, c, dot,
    hairline_h, mono, page_header_bar, scaled_rem, scroll_column, state_layer_hover, status_color,
    text, tonal_section, weight,
};
use state::LiveMatrix;

/// Duration after which a one-time post-update TopBar notice (`已更新到 vX.Y.Z`) auto-dismisses.
pub use state::APPLIED_NOTICE_AUTO_DISMISS;

const BRAND_ICON_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");
const BRAND_ICON_DARK_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-dark-64.png");

/// Map pure-data [`WindowBackdrop`] to GPUI's native [`WindowBackgroundAppearance`].
pub fn window_background_appearance(backdrop: WindowBackdrop) -> WindowBackgroundAppearance {
    match backdrop {
        WindowBackdrop::Opaque => WindowBackgroundAppearance::Opaque,
        WindowBackdrop::Transparent => WindowBackgroundAppearance::Transparent,
        WindowBackdrop::Mica => {
            #[cfg(windows)]
            {
                WindowBackgroundAppearance::MicaBackdrop
            }
            #[cfg(not(windows))]
            {
                WindowBackgroundAppearance::Blurred
            }
        }
        WindowBackdrop::MicaAlt => {
            #[cfg(windows)]
            {
                WindowBackgroundAppearance::MicaAltBackdrop
            }
            #[cfg(not(windows))]
            {
                WindowBackgroundAppearance::Blurred
            }
        }
        WindowBackdrop::Blurred => WindowBackgroundAppearance::Blurred,
    }
}

/// Legacy compatibility entry point called by `main.rs` before the window opens.
pub fn apply_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    apply_theme_spec(mode.palette(), None, None, DEFAULT_TEXT_SCALE, window, cx);
}

/// Authoritative Material 3 theme, font family, text scale, and native backdrop synchronization.
///
/// Shared across the main window (`ShellView`) and the tray popover so every surface inherits
/// identical typography, contrast-guaranteed accents, and translucency.
pub fn apply_theme_spec(
    p: &Palette,
    ui_font: Option<&str>,
    mono_font: Option<&str>,
    text_scale: f32,
    mut window: Option<&mut Window>,
    cx: &mut App,
) {
    let dark_mode = p.is_dark();
    let kit_mode = if dark_mode {
        KitThemeMode::Dark
    } else {
        KitThemeMode::Light
    };
    let scale = clamp_text_scale(text_scale);

    Theme::change(kit_mode, window.as_deref_mut(), cx);

    if let Some(win) = window {
        win.set_background_appearance(window_background_appearance(p.backdrop));
        win.set_rem_size(px(16.0 * scale));
    }

    let ui_family = fonts::resolve_ui_font(ui_font);
    let mono_family = fonts::resolve_mono_font(mono_font);
    let on_primary = c(p.on_primary);

    let theme = Theme::global_mut(cx);
    theme.font_family = ui_family.into();
    theme.mono_font_family = mono_family.into();
    theme.font_size = px(type_scale::BODY.0 * scale);
    theme.mono_font_size = px(type_scale::CODE.0 * scale);
    theme.radius = px(8.);
    theme.radius_lg = px(12.);

    // Canvas & ink
    theme.background = c(p.canvas).opacity(p.canvas_alpha);
    theme.foreground = c(p.text_primary);
    theme.muted = c(p.surface_container);
    theme.muted_foreground = c(p.text_secondary);
    theme.border = c(p.hairline);
    theme.input = c(p.border_strong);
    theme.ring = c(p.accent);
    theme.caret = c(p.accent);
    theme.selection = c(p.accent).opacity(if dark_mode { 0.28 } else { 0.20 });

    // Popovers, chrome, titlebar & lists
    theme.popover = c(p.elevated).opacity(p.elevated_alpha);
    theme.popover_foreground = c(p.text_primary);
    theme.sidebar = c(p.sidebar).opacity(p.shell_alpha);
    theme.sidebar_foreground = c(p.text_primary);
    theme.sidebar_border = c(p.hairline);
    theme.sidebar_accent = c(p.primary_container);
    theme.sidebar_accent_foreground = c(p.on_primary_container);
    theme.sidebar_primary = c(p.accent);
    theme.sidebar_primary_foreground = on_primary;
    theme.title_bar = c(p.sidebar).opacity(p.shell_alpha);
    theme.title_bar_border = Hsla::transparent_black();
    theme.colors.list = c(p.canvas);
    theme.list_even = c(p.surface_container);
    theme.list_head = c(p.surface_container_high);
    theme.list_hover = c(p.hover);
    theme.list_active = c(p.primary_container);
    theme.list_active_border = c(p.accent);
    theme.group_box = c(p.surface_container);
    theme.group_box_foreground = c(p.text_primary);
    theme.overlay = Hsla::black().opacity(if dark_mode { 0.48 } else { 0.26 });

    // Primary interactive accent
    theme.primary = c(p.accent);
    theme.primary_hover = c(p.accent_hover);
    theme.primary_active = c(p.accent_active);
    theme.primary_foreground = on_primary;
    theme.button_primary = c(p.accent);
    theme.button_primary_hover = c(p.accent_hover);
    theme.button_primary_active = c(p.accent_active);
    theme.button_primary_foreground = on_primary;

    // Default / secondary / ghost controls
    theme.button = c(p.elevated);
    theme.button_hover = c(p.hover);
    theme.button_active = c(p.surface_container_high);
    theme.button_foreground = c(p.text_primary);
    theme.secondary = c(p.surface_container_high);
    theme.secondary_hover = c(p.hover);
    theme.secondary_active = c(p.border_strong);
    theme.secondary_foreground = c(p.text_primary);
    theme.button_secondary = c(p.surface_container_high);
    theme.button_secondary_hover = c(p.hover);
    theme.button_secondary_active = c(p.border_strong);
    theme.button_secondary_foreground = c(p.text_primary);

    // State-layer hover wash
    theme.accent = c(p.hover);
    theme.accent_foreground = c(p.text_primary);

    // Semantic statuses
    theme.danger = c(p.error);
    theme.danger_hover = c(p.error).opacity(0.88);
    theme.danger_active = c(p.error).opacity(0.76);
    theme.danger_foreground = on_primary;
    theme.button_danger = c(p.error);
    theme.button_danger_hover = c(p.error).opacity(0.88);
    theme.button_danger_active = c(p.error).opacity(0.76);
    theme.button_danger_foreground = on_primary;

    theme.warning = c(p.warn);
    theme.warning_hover = c(p.warn).opacity(0.88);
    theme.warning_active = c(p.warn).opacity(0.76);
    theme.warning_foreground = c(0x1F1F1F);
    theme.button_warning = c(p.warn);
    theme.button_warning_hover = c(p.warn).opacity(0.88);
    theme.button_warning_active = c(p.warn).opacity(0.76);
    theme.button_warning_foreground = c(0x1F1F1F);

    theme.success = c(p.ok);
    theme.success_hover = c(p.ok).opacity(0.88);
    theme.success_active = c(p.ok).opacity(0.76);
    theme.success_foreground = on_primary;
    theme.button_success = c(p.ok);
    theme.button_success_hover = c(p.ok).opacity(0.88);
    theme.button_success_active = c(p.ok).opacity(0.76);
    theme.button_success_foreground = on_primary;

    theme.info = c(p.accent);
    theme.info_hover = c(p.accent_hover);
    theme.info_active = c(p.accent_active);
    theme.info_foreground = on_primary;
    theme.button_info = c(p.accent);
    theme.button_info_hover = c(p.accent_hover);
    theme.button_info_active = c(p.accent_active);
    theme.button_info_foreground = on_primary;

    theme.link = c(p.accent_text);
    theme.link_hover = c(p.accent_text).opacity(0.84);
    theme.link_active = c(p.accent);

    // Switches, scrollbars (kept fully transparent so built-in sheets/dialogs never paint ugly
    // vertical scrollbar chrome), tabs, tables
    theme.switch = c(p.border_strong);
    theme.switch_thumb = c(0xFFFFFF);
    theme.scrollbar = Hsla::transparent_black();
    theme.scrollbar_thumb = Hsla::transparent_black();
    theme.scrollbar_thumb_hover = Hsla::transparent_black();
    theme.tab = c(p.sidebar);
    theme.tab_bar = c(p.sidebar);
    theme.tab_active = c(p.elevated);
    theme.tab_foreground = c(p.text_secondary);
    theme.tab_active_foreground = c(p.text_primary);
    theme.table = c(p.canvas);
    theme.table_head = c(p.surface_container_high);
    theme.table_head_foreground = c(p.text_secondary);
    theme.table_hover = c(p.hover);
    theme.table_row_border = c(p.hairline);

    theme.tokens = ThemeTokens::from(&theme.colors);
}

fn nav_group_icon(group: NavGroupId) -> IconName {
    match group {
        NavGroupId::Capabilities => IconName::Frame,
        NavGroupId::ModelsGateway => IconName::Cpu,
        NavGroupId::Insights => IconName::ChartPie,
        NavGroupId::Settings => IconName::Settings,
    }
}

fn nav_icon(page: &PageId, capabilities: &[CapabilityPlugin]) -> IconName {
    match page {
        PageId::Overview => IconName::LayoutDashboard,
        PageId::Agents => IconName::Bot,
        PageId::Mcp => IconName::Network,
        PageId::Skills => IconName::BookOpen,
        PageId::Providers => IconName::Cpu,
        PageId::Routing => IconName::Replace,
        PageId::Gateway => IconName::Globe,
        PageId::Usage => IconName::ChartPie,
        PageId::Requests => IconName::FileText,
        PageId::Logs => IconName::SquareTerminal,
        PageId::Plugins => IconName::GalleryVerticalEnd,
        PageId::Settings(SettingsSection::Appearance) => IconName::Palette,
        PageId::Settings(SettingsSection::Network) => IconName::Globe,
        PageId::Settings(SettingsSection::General) => IconName::Settings2,
        PageId::Settings(SettingsSection::Sync) => IconName::RefreshCw,
        PageId::Settings(SettingsSection::Storage) => IconName::HardDrive,
        PageId::Capability(id) => {
            let slot = capabilities
                .iter()
                .find(|c| &c.plugin_id == id)
                .map(|c| c.slot.as_str());
            match slot {
                Some("mcp") => IconName::Network,
                Some("skills") => IconName::BookOpen,
                _ => IconName::SquareTerminal,
            }
        }
    }
}

enum PendingFontSelection {
    Ui(String),
    Mono(String),
    Scheme(fonts::FontScheme),
}

/// Main window shell view: single-line TopBar + 2-level collapsible drawer + rounded workspace sheet.
pub struct ShellView {
    mode: ThemeMode,
    theme_preset: ThemePreset,
    appearance_mode: AppearanceMode,
    accent: AccentPreset,
    ui_font: Option<String>,
    mono_font: Option<String>,
    custom_fonts_expanded: bool,
    fonts_initialized: bool,
    installed_fonts: BTreeSet<String>,
    downloading_fonts: BTreeSet<String>,
    font_download_error: Option<String>,
    font_download_task: Option<Task<()>>,
    text_scale: f32,
    close_to_tray: bool,
    reduce_motion: bool,
    hide_accounts: bool,
    sidebar_collapsed: bool,
    sidebar_prev_collapsed: bool,
    sidebar_anim_epoch: u64,
    system_is_dark: bool,
    palette: Palette,
    theme_sync_needed: bool,
    brand_light: Arc<Image>,
    brand_dark: Arc<Image>,
    capabilities: Vec<CapabilityPlugin>,
    nav: NavModel,
    expanded_groups: BTreeSet<NavGroupId>,
    group_anim_epochs: BTreeMap<NavGroupId, u64>,
    page: PageId,
    page_transition_seq: u64,
    drawer: bool,
    load_mode: LoadMode,
    targets_specific: bool,
    agents: Vec<(String, bool)>,
    filter: usize,
    live: Option<LiveMatrix>,
    ota_hint: Option<String>,
    ota_hint_dismiss_task: Option<Task<()>>,
    ota_hint_dismiss_pending: bool,
    palette_open: bool,
    palette_query: String,
    palette_selected: usize,
    appearance_menu_open: bool,
    overlay_epoch: u64,
    gateway_copied: bool,
    gateway_copy_task: Option<Task<()>>,
    focus_handle: Option<FocusHandle>,
    scope: InstanceScope,
    scope_menu_open: bool,
    zone_filter: usize,
    window_bounds_sub: Option<Subscription>,
    window_appearance_sub: Option<Subscription>,
    bounds_save_task: Option<Task<()>>,
    inspected_plugin_id: RefCell<Option<String>>,
    plugin_inspector: RefCell<Option<Entity<plugins::PluginInspectorView>>>,
}

impl std::fmt::Debug for ShellView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellView")
            .field("mode", &self.mode)
            .field("theme_preset", &self.theme_preset)
            .field("accent", &self.accent)
            .field("page", &self.page)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl ShellView {
    /// Construct the shell with initial page, theme polarity, and demo drawer state.
    pub fn new(page: PageId, mode: ThemeMode, drawer: bool) -> Self {
        let capabilities = demo_capabilities();
        let nav = NavModel::build(&capabilities);
        let brand_light = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_LIGHT_PNG.to_vec(),
        ));
        let brand_dark = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_DARK_PNG.to_vec(),
        ));
        let theme_preset = mode.default_preset();
        let appearance_mode = mode.appearance_mode();
        let accent = AccentPreset::GoogleBlue;
        let palette = Palette::for_preset(theme_preset, accent);

        let mut expanded_groups = BTreeSet::new();
        for id in [
            NavGroupId::Capabilities,
            NavGroupId::ModelsGateway,
            NavGroupId::Insights,
            NavGroupId::Settings,
        ] {
            if id.default_expanded() {
                expanded_groups.insert(id);
            }
        }
        if let Some(parent) = page.parent_group() {
            expanded_groups.insert(parent);
        }

        let mut view = Self {
            mode,
            theme_preset,
            appearance_mode,
            accent,
            ui_font: None,
            mono_font: None,
            custom_fonts_expanded: false,
            fonts_initialized: false,
            installed_fonts: BTreeSet::new(),
            downloading_fonts: BTreeSet::new(),
            font_download_error: None,
            font_download_task: None,
            text_scale: DEFAULT_TEXT_SCALE,
            close_to_tray: true,
            reduce_motion: false,
            hide_accounts: false,
            sidebar_collapsed: false,
            sidebar_prev_collapsed: false,
            sidebar_anim_epoch: 0,
            system_is_dark: mode == ThemeMode::Dark,
            palette,
            theme_sync_needed: true,
            brand_light,
            brand_dark,
            capabilities,
            nav,
            expanded_groups,
            group_anim_epochs: BTreeMap::new(),
            page: PageId::Overview,
            page_transition_seq: 0,
            drawer,
            load_mode: LoadMode::Static,
            targets_specific: true,
            agents: Vec::new(),
            filter: 0,
            live: None,
            ota_hint: None,
            ota_hint_dismiss_task: None,
            ota_hint_dismiss_pending: false,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            appearance_menu_open: false,
            overlay_epoch: 0,
            gateway_copied: false,
            gateway_copy_task: None,
            focus_handle: None,
            scope: InstanceScope::FederationAll,
            scope_menu_open: false,
            zone_filter: 0,
            window_bounds_sub: None,
            window_appearance_sub: None,
            bounds_save_task: None,
            inspected_plugin_id: RefCell::new(None),
            plugin_inspector: RefCell::new(None),
        };
        view.goto(page);
        view
    }

    /// Bind window focus handle for global shortcuts (`Ctrl/Cmd+K`, zoom, sidebar toggle).
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus_handle = Some(cx.focus_handle());
        self
    }

    /// Show one-time post-update notice in the TopBar (`已更新到 vX.Y.Z`).
    ///
    /// Applied update notices automatically arm an 8-second one-shot dismiss timer on next render.
    pub fn set_ota_hint(&mut self, hint: Option<String>) {
        let is_applied = hint.as_deref().is_some_and(state::is_applied_update_hint);
        self.ota_hint = hint;
        self.ota_hint_dismiss_task = None;
        self.ota_hint_dismiss_pending = is_applied;
    }

    /// Arm (or cancel) the one-shot auto-dismiss timer for post-update TopBar notices.
    ///
    /// When `ota_hint` holds `已更新到 v...`, ensures a single 8-second timer is running without
    /// resetting an already-armed countdown. When `ota_hint` is cleared or replaced by an
    /// actionable hint (`更新可用 v...`, `正在下载...`, `重启以更新`), cancels any pending timer.
    pub(super) fn ensure_ota_dismiss_timer(&mut self, cx: &mut Context<Self>) {
        if !self
            .ota_hint
            .as_deref()
            .is_some_and(state::is_applied_update_hint)
        {
            self.ota_hint_dismiss_task = None;
            self.ota_hint_dismiss_pending = false;
            return;
        }
        if self.ota_hint_dismiss_task.is_some() && !self.ota_hint_dismiss_pending {
            return;
        }
        self.ota_hint_dismiss_pending = false;
        self.ota_hint_dismiss_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(APPLIED_NOTICE_AUTO_DISMISS)
                .await;
            let _ = this.update(cx, |this, cx| {
                this.ota_hint_dismiss_task = None;
                if state::dismiss_applied_ota_hint(&mut this.ota_hint) {
                    cx.notify();
                }
            });
        }));
    }

    /// Navigate directly to `page` (used by system tray deep-links) and close transient overlays.
    pub fn navigate_to(&mut self, page: PageId, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.appearance_menu_open = false;
        self.scope_menu_open = false;
        self.goto(page);
        cx.notify();
    }

    /// Current privacy mask flag (used by Wave 3B pages to mask account emails / identifiers).
    #[allow(dead_code)]
    pub fn hide_accounts(&self) -> bool {
        self.hide_accounts
    }

    /// Current reduced-motion flag (honored by all motion helpers).
    #[allow(dead_code)]
    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    /// Current close-to-tray preference (synced with `DesktopPrefs::close_to_tray`).
    #[allow(dead_code)]
    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray
    }

    /// Current active Plugin Center category tab.
    #[allow(dead_code)]
    pub fn plugin_filter_tab(&self) -> PluginTab {
        self.live
            .as_ref()
            .map_or(PluginTab::All, |l| l.selected_plugin_tab)
    }

    /// Switch active Plugin Center category tab and persist to `config/desktop.json`.
    #[allow(dead_code)]
    pub(super) fn set_plugin_tab(&mut self, tab: PluginTab, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.selected_plugin_tab = tab;
        }
        self.persist_prefs();
        cx.notify();
    }

    /// Select or clear the request trace shown in the Request Detail Sheet.
    #[allow(dead_code)]
    pub(super) fn select_trace(&mut self, trace_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.selected_trace_id = trace_id;
        }
        cx.notify();
    }

    /// Authoritative MCP capability visibility flag (`Status.mcp_enabled`).
    pub(super) fn is_mcp_enabled(&self) -> bool {
        match &self.live {
            Some(live) => live.mcp_enabled,
            None => self.capabilities.iter().any(|c| c.slot == "mcp"),
        }
    }

    /// Authoritative Skills capability visibility flag (`Status.skills_enabled` & `LocalHost`).
    pub(super) fn is_skills_enabled(&self) -> bool {
        match &self.live {
            Some(live) => live.skills_enabled,
            None => self.capabilities.iter().any(|c| c.slot == "skills"),
        }
    }

    /// Rebuild 2-level navigation model from current capabilities + `mcp_enabled` / `skills_enabled`.
    ///
    /// Gates `invalid_page` fallback behind live hydration (`live.overview.is_some()` for MCP/Skills
    /// and `live.snapshot_loaded` for Capability pages) so cold opens and tray deep-links never get
    /// bounced to `Overview` before the first gateway snapshot arrives.
    pub(super) fn rebuild_nav(&mut self) {
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();
        self.nav = NavModel::build_with_visibility(&self.capabilities, mcp_enabled, skills_enabled);

        let overview_hydrated = self.live.as_ref().is_none_or(|l| l.overview.is_some());
        let snapshot_hydrated = self.live.as_ref().is_none_or(|l| l.snapshot_loaded);
        let invalid_page = match &self.page {
            PageId::Mcp => overview_hydrated && !mcp_enabled,
            PageId::Skills => overview_hydrated && !skills_enabled,
            PageId::Capability(pid) => {
                snapshot_hydrated && !self.capabilities.iter().any(|c| &c.plugin_id == pid)
            }
            _ => false,
        };
        if invalid_page {
            self.page = PageId::Overview;
            self.page_transition_seq = self.page_transition_seq.wrapping_add(1);
        }
    }

    /// Hydrate shell theme, typography, zoom, privacy, and sidebar prefs loaded from disk.
    pub(super) fn hydrate_prefs(&mut self, prefs: &DesktopPrefs) {
        self.theme_preset = prefs.theme_preset;
        self.appearance_mode = prefs.appearance_mode;
        self.accent = prefs.accent;
        self.ui_font = prefs.ui_font.clone();
        self.mono_font = prefs.mono_font.clone();
        self.text_scale = clamp_text_scale(prefs.text_scale);
        self.close_to_tray = prefs.close_to_tray;
        self.reduce_motion = prefs.reduce_motion;
        self.hide_accounts = prefs.hide_accounts;
        self.sidebar_collapsed = prefs.sidebar_collapsed;
        self.sidebar_prev_collapsed = prefs.sidebar_collapsed;
        self.refresh_palette();
        self.theme_sync_needed = true;
    }

    pub(super) fn refresh_palette(&mut self) {
        let dark = self
            .appearance_mode
            .resolve_dark(self.theme_preset, self.system_is_dark);
        self.palette = Palette::resolve(self.theme_preset, self.accent, dark);
        self.mode = if self.palette.is_dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
    }

    pub(super) fn sync_window_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_sync_needed = false;
        apply_theme_spec(
            &self.palette,
            self.ui_font.as_deref(),
            self.mono_font.as_deref(),
            self.text_scale,
            Some(window),
            cx,
        );
    }

    /// Legacy binary light/dark toggle entry point (preserves frosted/gradient preset families).
    pub(super) fn set_theme(
        &mut self,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dark = mode == ThemeMode::Dark;
        self.theme_preset = self.theme_preset.with_polarity(dark);
        self.appearance_mode = mode.appearance_mode();
        self.refresh_palette();
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Select one of the 12 curated theme presets and immediately update window backdrop & colors.
    ///
    /// Dual-polarity gradient presets preserve the user's current `AppearanceMode` polarity so
    /// clicking a dark gradient preview never flashes back to light mode.
    pub(super) fn set_theme_preset(
        &mut self,
        preset: ThemePreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_preset = preset;
        match preset {
            ThemePreset::GoogleDark
            | ThemePreset::EspressoDark
            | ThemePreset::MidnightNord
            | ThemePreset::FrostedObsidian => {
                self.appearance_mode = AppearanceMode::Dark;
            }
            ThemePreset::GoogleLight
            | ThemePreset::WarmPaper
            | ThemePreset::NordicFrost
            | ThemePreset::FrostedLight => {
                self.appearance_mode = AppearanceMode::Light;
            }
            ThemePreset::AuroraGlass
            | ThemePreset::MistGradient
            | ThemePreset::SunsetGlass
            | ThemePreset::SakuraGlass => {
                // Keep Light / Dark / System polarity intact for dual-polarity gradient themes.
            }
        }
        self.refresh_palette();
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Switch appearance polarity mode (`System` | `Light` | `Dark`).
    pub(super) fn set_appearance_mode(
        &mut self,
        mode: AppearanceMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.appearance_mode = mode;
        match mode {
            AppearanceMode::Light => self.theme_preset = self.theme_preset.with_polarity(false),
            AppearanceMode::Dark => self.theme_preset = self.theme_preset.with_polarity(true),
            AppearanceMode::System => {}
        }
        self.refresh_palette();
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Switch dynamic Material 3 accent preset.
    pub(super) fn set_accent(
        &mut self,
        accent: AccentPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.accent = accent;
        self.refresh_palette();
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Update custom UI sans font (`None` resets to platform default).
    pub(super) fn set_ui_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ui_font = font.filter(|s| !s.trim().is_empty());
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Update custom monospace font (`None` resets to platform default).
    pub(super) fn set_mono_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mono_font = font.filter(|s| !s.trim().is_empty());
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Apply a curated UI + Mono [`fonts::FontScheme`] pairing immediately and persist.
    pub(super) fn set_font_scheme(
        &mut self,
        scheme: fonts::FontScheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ui_font = scheme.ui_font().map(str::to_string);
        self.mono_font = scheme.mono_font().map(str::to_string);
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Scan `~/.zenpie/data/fonts/` once on startup, register cached open-source TTF/OTF files
    /// live into GPUI, and hydrate the installed font lookup set.
    fn load_cached_fonts_once(&mut self, cx: &mut Context<Self>) {
        self.fonts_initialized = true;
        if let Some(dir) = font_store::fonts_dir() {
            let cached = font_store::read_cached_font_files(&dir);
            if !cached.is_empty() {
                let payloads: Vec<Cow<'static, [u8]>> =
                    cached.into_iter().map(Cow::Owned).collect();
                if let Err(err) = cx.text_system().add_fonts(payloads) {
                    tracing::warn!(error = %err, "failed to register cached local fonts");
                }
            }
        }
        self.refresh_installed_fonts(cx);
    }

    /// Refresh the cached case-insensitive installed-font set from GPUI's live text system.
    fn refresh_installed_fonts(&mut self, cx: &App) {
        let names = cx.text_system().all_font_names();
        self.installed_fonts = font_store::installed_font_set(&names);
    }

    pub(super) fn is_font_downloading(&self, family: &str) -> bool {
        self.downloading_fonts
            .contains(&font_store::normalize_family(family))
    }

    pub(super) fn is_scheme_downloading(&self, scheme: fonts::FontScheme) -> bool {
        [scheme.ui_font(), scheme.mono_font()]
            .into_iter()
            .flatten()
            .any(|fam| self.is_font_downloading(fam))
    }

    /// Select a UI sans font: applies immediately if installed, or downloads & registers live
    /// into `~/.zenpie/data/fonts/` when backed by a verified open-source font entry.
    pub(super) fn select_ui_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_download_error = None;
        let Some(family) = font.filter(|s| !s.trim().is_empty()) else {
            self.set_ui_font(None, window, cx);
            return;
        };
        if font_store::is_font_installed(&self.installed_fonts, &family) {
            self.set_ui_font(Some(family), window, cx);
            return;
        }
        if let Some(spec) = font_store::find_downloadable(&family) {
            self.download_and_apply_fonts(
                vec![spec],
                PendingFontSelection::Ui(spec.family.to_string()),
                window,
                cx,
            );
        } else {
            self.font_download_error = Some(format!("当前系统未安装字体「{family}」"));
            cx.notify();
        }
    }

    /// Select a monospace font: applies immediately if installed, or downloads & registers live
    /// into `~/.zenpie/data/fonts/` when backed by a verified open-source font entry.
    pub(super) fn select_mono_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_download_error = None;
        let Some(family) = font.filter(|s| !s.trim().is_empty()) else {
            self.set_mono_font(None, window, cx);
            return;
        };
        if font_store::is_font_installed(&self.installed_fonts, &family) {
            self.set_mono_font(Some(family), window, cx);
            return;
        }
        if let Some(spec) = font_store::find_downloadable(&family) {
            self.download_and_apply_fonts(
                vec![spec],
                PendingFontSelection::Mono(spec.family.to_string()),
                window,
                cx,
            );
        } else {
            self.font_download_error = Some(format!("当前系统未安装字体「{family}」"));
            cx.notify();
        }
    }

    /// Select a curated [`fonts::FontScheme`]: applies immediately if ready, or downloads any
    /// missing open-source fonts in the background and registers + applies them without restart.
    pub(super) fn select_font_scheme(
        &mut self,
        scheme: fonts::FontScheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_download_error = None;
        match font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts) {
            Ok(missing) if missing.is_empty() => {
                self.set_font_scheme(scheme, window, cx);
            }
            Ok(missing) => {
                self.download_and_apply_fonts(
                    missing,
                    PendingFontSelection::Scheme(scheme),
                    window,
                    cx,
                );
            }
            Err(_) if self.installed_fonts.is_empty() => {
                // Headless / unenumerated font backend fallback.
                self.set_font_scheme(scheme, window, cx);
            }
            Err(unavailable) => {
                self.font_download_error = Some(format!(
                    "当前系统未安装所需字体：{}",
                    unavailable.join("、")
                ));
                cx.notify();
            }
        }
    }

    fn download_and_apply_fonts(
        &mut self,
        specs: Vec<&'static font_store::DownloadableFont>,
        target: PendingFontSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = font_store::fonts_dir() else {
            self.font_download_error = Some("无法定位本地字体缓存目录 ~/.zenpie/data/fonts".into());
            cx.notify();
            return;
        };
        let keys: Vec<String> = specs
            .iter()
            .map(|spec| font_store::normalize_family(spec.family))
            .collect();
        for key in &keys {
            self.downloading_fonts.insert(key.clone());
        }
        self.font_download_error = None;
        cx.notify();

        self.font_download_task = Some(cx.spawn_in(window, async move |this, cx| {
            let download_result = cx
                .background_executor()
                .spawn(async move {
                    let mut blobs = Vec::with_capacity(specs.len());
                    for spec in specs {
                        let (_path, bytes) = font_store::download_font_blocking(spec, &dir)?;
                        blobs.push(bytes);
                    }
                    Ok::<Vec<Vec<u8>>, String>(blobs)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.font_download_task = None;
                for key in &keys {
                    this.downloading_fonts.remove(key);
                }
                match download_result {
                    Ok(blobs) => {
                        let payloads: Vec<Cow<'static, [u8]>> =
                            blobs.into_iter().map(Cow::Owned).collect();
                        if let Err(err) = cx.text_system().add_fonts(payloads) {
                            this.font_download_error = Some(format!("注册下载字体失败：{err}"));
                            cx.notify();
                            return;
                        }
                        this.refresh_installed_fonts(cx);
                        this.font_download_error = None;
                        match target {
                            PendingFontSelection::Ui(fam) => {
                                this.set_ui_font(Some(fam), window, cx);
                            }
                            PendingFontSelection::Mono(fam) => {
                                this.set_mono_font(Some(fam), window, cx);
                            }
                            PendingFontSelection::Scheme(scheme) => {
                                this.set_font_scheme(scheme, window, cx);
                            }
                        }
                    }
                    Err(err) => {
                        this.font_download_error = Some(err);
                        cx.notify();
                    }
                }
            });
        }));
    }

    /// Set exact text scale (`0.90..=1.25`) and immediately update `rem_size` & `Theme`.
    pub(super) fn set_text_scale(
        &mut self,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped = clamp_text_scale(scale);
        if (self.text_scale - clamped).abs() < 0.001 {
            return;
        }
        self.text_scale = clamped;
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    /// Step text scale up or down along [`TEXT_SCALE_STEPS`].
    pub(super) fn step_zoom(&mut self, delta: i8, window: &mut Window, cx: &mut Context<Self>) {
        let next = step_text_scale(self.text_scale, delta);
        self.set_text_scale(next, window, cx);
    }

    /// Toggle account privacy mask (`hide_accounts`).
    pub(super) fn toggle_hide_accounts(&mut self, cx: &mut Context<Self>) {
        self.hide_accounts = !self.hide_accounts;
        self.persist_prefs();
        cx.notify();
    }

    /// Toggle reduced-motion preference (`reduce_motion`).
    pub(super) fn set_reduce_motion(&mut self, reduced: bool, cx: &mut Context<Self>) {
        self.reduce_motion = reduced;
        self.persist_prefs();
        cx.notify();
    }

    /// Toggle close-to-tray preference (`close_to_tray`).
    pub(super) fn set_close_to_tray(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.close_to_tray = enabled;
        self.persist_prefs();
        cx.notify();
    }

    /// Toggle collapsed 64px icon-rail preference.
    pub(super) fn toggle_sidebar_collapsed(&mut self, cx: &mut Context<Self>) {
        self.sidebar_prev_collapsed = self.sidebar_collapsed;
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.sidebar_anim_epoch = self.sidebar_anim_epoch.wrapping_add(1);
        self.persist_prefs();
        cx.notify();
    }

    fn toggle_nav_group(&mut self, id: NavGroupId, cx: &mut Context<Self>) {
        if self.expanded_groups.contains(&id) {
            self.expanded_groups.remove(&id);
        } else {
            self.expanded_groups.insert(id);
            let epoch = self.group_anim_epochs.entry(id).or_insert(0);
            *epoch = epoch.wrapping_add(1);
        }
        cx.notify();
    }

    /// Trigger page-entry lazy loads & sub-tab sync for the currently active `self.page`.
    ///
    /// Shared by [`Self::goto`] and [`Self::connect_local`] so cold-opening directly to `Usage`,
    /// `Logs`, `Settings(Network)`, `Routing`, or `Capability(pid)` always hydrates immediately.
    pub(super) fn on_page_entered(&mut self) {
        let Some(live) = &mut self.live else {
            return;
        };
        match &self.page {
            PageId::Providers => live.models_tab = 0,
            PageId::Routing => live.models_tab = 1,
            PageId::Usage if live.provider_quotas.is_none() && !live.provider_quotas_loading => {
                live.provider_quotas_loading = true;
                let _ = live.tx.send(crate::session::Command::RefreshProviderQuotas);
            }
            PageId::Logs => {
                let _ = live.tx.send(crate::session::Command::LoadLogFiles);
            }
            PageId::Settings(SettingsSection::Network) => {
                let _ = live.tx.send(crate::session::Command::LoadNetworkConfig);
            }
            PageId::Capability(pid)
                if !live.plugin_ui_cache.contains_key(pid)
                    && !live.plugin_ui_loading.contains(pid) =>
            {
                let _ = live
                    .tx
                    .send(crate::session::Command::LoadPluginUi(pid.clone()));
            }
            _ => {}
        }
    }

    pub(super) fn goto(&mut self, page: PageId) {
        let overview_hydrated = self.live.as_ref().is_some_and(|l| l.overview.is_some());
        let page = match page {
            PageId::Mcp if overview_hydrated && !self.is_mcp_enabled() => PageId::Overview,
            PageId::Skills if overview_hydrated && !self.is_skills_enabled() => PageId::Overview,
            other => other,
        };
        if let PageContent::MasterDetail(md) = demo_page(&page, false) {
            self.load_mode = md.detail.load_mode;
            self.targets_specific = md.detail.targets_specific;
            self.agents = md.detail.agents.clone();
        }
        if let Some(parent) = page.parent_group()
            && self.expanded_groups.insert(parent)
        {
            let epoch = self.group_anim_epochs.entry(parent).or_insert(0);
            *epoch = epoch.wrapping_add(1);
        }
        if self.page != page {
            self.page_transition_seq = self.page_transition_seq.wrapping_add(1);
        }
        self.page = page;
        if self.page != PageId::Plugins {
            self.clear_plugin_inspector();
        }
        self.on_page_entered();
        self.persist_prefs();
    }

    pub(super) fn palette(&self) -> &Palette {
        &self.palette
    }

    fn gateway_endpoint_and_port(&self) -> (String, String, Status) {
        let status = self.live.as_ref().map_or(Status::Ok, |live| live.status);
        let raw_addr = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map(|ov| ov.status.inference_addr.clone())
            .unwrap_or_else(|| "127.0.0.1:3625".to_string());
        let port = raw_addr
            .rsplit_once(':')
            .map(|(_, p)| format!(":{p}"))
            .unwrap_or_else(|| ":3625".to_string());
        let url = if raw_addr.starts_with("http://") || raw_addr.starts_with("https://") {
            raw_addr
        } else {
            format!("http://{raw_addr}")
        };
        (url, port, status)
    }

    fn copy_gateway_endpoint(&mut self, cx: &mut Context<Self>) {
        let (url, _, _) = self.gateway_endpoint_and_port();
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.gateway_copied = true;
        cx.notify();
        self.gateway_copy_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.gateway_copied = false;
                cx.notify();
            });
        }));
    }

    fn top_bar(&self, effective_collapsed: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let left_pad = if cfg!(target_os = "macos") {
            size::MACOS_TRAFFIC_LIGHTS + 8.
        } else {
            12.
        };
        let shortcut = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let brand_img = if p.is_dark() {
            self.brand_dark.clone()
        } else {
            self.brand_light.clone()
        };
        let hover_bg = state_layer_hover(p, false);

        let has_peers = self.live.as_ref().is_some_and(|l| !l.peers.is_empty());
        let scope_label = if !has_peers {
            "本地".to_string()
        } else {
            match &self.scope {
                InstanceScope::FederationAll => {
                    let peers = self.live.as_ref().map(|l| &l.peers[..]).unwrap_or(&[]);
                    let online = 1 + peers
                        .iter()
                        .filter(|pr| pr.health == zenpie_api::PeerHealth::Online)
                        .count();
                    let total = 1 + peers.len();
                    format!("全部节点 · {online}/{total}")
                }
                InstanceScope::Node(id) if id == "local" => "本机服务".to_string(),
                InstanceScope::Node(id) => self
                    .live
                    .as_ref()
                    .and_then(|l| l.peers.iter().find(|pr| &pr.id == id))
                    .map(|pr| format!("{}（{}）", pr.name, zone_label(pr.zone)))
                    .unwrap_or_else(|| id.clone()),
            }
        };
        let live_status = self.live.as_ref().map_or(Status::Ok, |live| live.status);

        // Every interactive button inside TitleBar MUST keep `.occlude()` for Windows hit-testing!
        let sidebar_toggle = div()
            .id("toggle-sidebar-rail")
            .occlude()
            .flex_none()
            .size(px(30.))
            .rounded_full()
            .cursor_pointer()
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(if effective_collapsed {
                    IconName::PanelLeftOpen
                } else {
                    IconName::PanelLeftClose
                })
                .size(px(16.))
                .text_color(c(p.text_secondary)),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.toggle_sidebar_collapsed(cx);
            }));

        let left_scope = if has_peers {
            Some(
                div()
                    .id("toggle-scope-menu")
                    .occlude()
                    .flex_none()
                    .h(px(28.))
                    .px(px(10.))
                    .rounded_full()
                    .bg(c(p.surface_container_high).opacity(if p.is_translucent() {
                        0.72
                    } else {
                        1.0
                    }))
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(dot(p, live_status))
                    .child(
                        text(type_scale::SUB, p.text_primary, scope_label)
                            .font_weight(weight(500))
                            .whitespace_nowrap(),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(px(12.))
                            .text_color(c(p.text_secondary)),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.appearance_menu_open = false;
                        this.palette_open = false;
                        this.scope_menu_open = !this.scope_menu_open;
                        this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        } else {
            None
        };

        let left_zone = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(sidebar_toggle)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(img(brand_img).size(px(23.)).rounded(px(6.)))
                    .child(
                        div()
                            .text_size(scaled_rem(16.))
                            .font_weight(weight(600))
                            .line_height(scaled_rem(20.))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .child("ZenPie"),
                    ),
            )
            .when_some(left_scope, |bar, scope| bar.child(scope))
            .when_some(
                self.live.as_ref().and_then(|live| live.message.clone()),
                |bar, message| {
                    let msg_color = if live_status == Status::Error {
                        p.error
                    } else {
                        p.text_secondary
                    };
                    bar.child(
                        div().flex_1().min_w_0().pl(px(4.)).overflow_hidden().child(
                            text(type_scale::SUB, msg_color, message)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                    )
                },
            );

        let search_bg = if p.is_translucent() {
            c(p.canvas).opacity(if p.is_dark() { 0.56 } else { 0.72 })
        } else {
            c(p.surface_container_high)
        };
        let center_cmd = div()
            .id("open-command-palette")
            .occlude()
            .flex_initial()
            .w(px(360.))
            .min_w(px(200.))
            .max_w(px(size::COMMAND_BAR_W.1))
            .h(px(32.))
            .px(px(14.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .rounded_full()
            .bg(search_bg)
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(14.))
                            .text_color(c(p.text_secondary)),
                    )
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            "搜索页面、工具、主题或操作…",
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
            )
            .child(mono(p.text_tertiary, shortcut, cx).whitespace_nowrap())
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.appearance_menu_open = false;
                this.scope_menu_open = false;
                this.palette_open = !this.palette_open;
                this.palette_query.clear();
                this.palette_selected = 0;
                this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                if let Some(fh) = &this.focus_handle {
                    window.focus(fh, cx);
                }
                cx.notify();
            }));

        let privacy_bg = if self.hide_accounts {
            c(p.primary_container)
        } else {
            Hsla::transparent_black()
        };
        let privacy_fg = if self.hide_accounts {
            p.on_primary_container
        } else {
            p.text_secondary
        };

        let appearance_btn_bg = if self.appearance_menu_open {
            c(p.primary_container)
        } else if p.is_translucent() {
            c(p.canvas).opacity(if p.is_dark() { 0.45 } else { 0.65 })
        } else {
            c(p.surface_container_high)
        };
        let appearance_btn_fg = if self.appearance_menu_open {
            p.on_primary_container
        } else {
            p.text_primary
        };

        let right_zone = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(6.))
            .when_some(self.ota_hint.clone(), |bar, hint| {
                bar.child(
                    div()
                        .id("ota-hint")
                        .occlude()
                        .flex_none()
                        .h(px(28.))
                        .px(px(11.))
                        .rounded_full()
                        .bg(c(p.primary_container))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.on_primary_container))
                                .whitespace_nowrap()
                                .child(hint),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if state::dismiss_applied_ota_hint(&mut this.ota_hint) {
                                this.ota_hint_dismiss_task = None;
                                this.ota_hint_dismiss_pending = false;
                            }
                            this.goto(PageId::Settings(SettingsSection::Storage));
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("toggle-hide-accounts")
                    .occlude()
                    .flex_none()
                    .size(px(30.))
                    .rounded_full()
                    .bg(privacy_bg)
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(if self.hide_accounts {
                            IconName::EyeOff
                        } else {
                            IconName::Eye
                        })
                        .size(px(15.))
                        .text_color(c(privacy_fg)),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.toggle_hide_accounts(cx);
                    })),
            )
            .child(
                div()
                    .id("toggle-appearance-menu")
                    .occlude()
                    .flex_none()
                    .h(px(30.))
                    .px(px(11.))
                    .rounded_full()
                    .bg(appearance_btn_bg)
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(if self.theme_preset.is_translucent() {
                            IconName::Palette
                        } else if p.is_dark() {
                            IconName::Moon
                        } else {
                            IconName::Sun
                        })
                        .size(px(14.))
                        .text_color(c(appearance_btn_fg)),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(appearance_btn_fg))
                            .whitespace_nowrap()
                            .child(self.theme_preset.label()),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.palette_open = false;
                        this.scope_menu_open = false;
                        this.appearance_menu_open = !this.appearance_menu_open;
                        this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                        cx.notify();
                    })),
            );

        // Keep `flex_1 + min_w_0 + overflow_hidden` so native Windows min/max/close never clip.
        let content = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .h_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .pr(px(10.))
            .child(left_zone)
            .child(center_cmd)
            .child(right_zone);

        TitleBar::new()
            .h(px(size::TOPBAR_H))
            .pl(px(left_pad))
            .bg(Hsla::transparent_black())
            .child(content)
    }

    fn nav_leaf_pill(
        &self,
        item: &NavItem,
        collapsed: bool,
        is_child: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let active = item.page == self.page;
        let target = item.page.clone();
        let icon = nav_icon(&item.page, &self.capabilities);
        let update_count = if item.page == PageId::Plugins {
            self.live
                .as_ref()
                .map(|l| l.plugin_update_count())
                .filter(|&n| n > 0)
        } else {
            None
        };

        let fg = if active {
            p.on_primary_container
        } else if is_child {
            p.text_secondary
        } else {
            p.text_primary
        };
        let icon_fg = if active {
            p.on_primary_container
        } else {
            p.text_secondary
        };
        let hover_bg = state_layer_hover(p, active);
        let row_h = if is_child { 32. } else { 36. };

        div()
            .id(SharedString::from(format!("nav-{}", item.page.as_key())))
            .mx(px(if collapsed {
                10.
            } else if is_child {
                0.
            } else {
                10.
            }))
            .h(px(row_h))
            .px(px(if collapsed { 0. } else { 12. }))
            .rounded_full()
            .cursor_pointer()
            .flex()
            .items_center()
            .when(collapsed, |d| d.justify_center())
            .when(!collapsed, |d| d.justify_between())
            .gap(px(8.))
            .when(active, |d| d.bg(c(p.primary_container)))
            .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_w_0()
                    .when(!is_child || collapsed, |d| {
                        d.child(Icon::new(icon).size(px(16.)).text_color(c(icon_fg)))
                    })
                    .when(!collapsed, |d| {
                        let scale = if is_child {
                            type_scale::SUB
                        } else {
                            type_scale::BODY
                        };
                        d.child(
                            text(scale, fg, item.label.clone())
                                .font_weight(weight(if active { 600 } else { 500 }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                    }),
            )
            .when(!collapsed, |d| {
                d.when_some(update_count, |d, count| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(600))
                            .text_color(c(if active {
                                p.on_primary_container
                            } else {
                                p.accent_text
                            }))
                            .child(count.to_string()),
                    )
                })
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.goto(target.clone());
                this.drawer = false;
                cx.notify();
            }))
            .into_any_element()
    }

    fn nav_group_block(
        &self,
        group: &NavGroup,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let has_active_child = group.contains_page(&self.page);
        let group_id = group.id;
        let default_target = group.default_page.clone();
        let expanded = self.expanded_groups.contains(&group_id);
        let hover_bg = state_layer_hover(p, has_active_child && collapsed);

        if collapsed {
            let fg = if has_active_child {
                p.on_primary_container
            } else {
                p.text_secondary
            };
            return div()
                .id(SharedString::from(format!(
                    "nav-group-{}",
                    group_id.as_key()
                )))
                .mx(px(10.))
                .h(px(36.))
                .rounded_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .when(has_active_child, |d| d.bg(c(p.primary_container)))
                .when(!has_active_child, move |d| d.hover(move |h| h.bg(hover_bg)))
                .child(
                    Icon::new(nav_group_icon(group_id))
                        .size(px(16.))
                        .text_color(c(fg)),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.goto(default_target.clone());
                    this.drawer = false;
                    cx.notify();
                }))
                .into_any_element();
        }

        let parent_fg = if has_active_child && !expanded {
            p.on_primary_container
        } else {
            p.text_primary
        };
        let parent_icon_fg = if has_active_child && !expanded {
            p.on_primary_container
        } else {
            p.text_secondary
        };

        let header_row = div()
            .id(SharedString::from(format!(
                "nav-group-{}",
                group_id.as_key()
            )))
            .mx(px(10.))
            .h(px(36.))
            .px(px(12.))
            .rounded_full()
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .when(has_active_child && !expanded, |d| {
                d.bg(c(p.primary_container))
            })
            .when(!(has_active_child && !expanded), move |d| {
                d.hover(move |h| h.bg(hover_bg))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_w_0()
                    .child(
                        Icon::new(nav_group_icon(group_id))
                            .size(px(16.))
                            .text_color(c(parent_icon_fg)),
                    )
                    .child(
                        text(type_scale::BODY, parent_fg, group.label.clone())
                            .font_weight(weight(if has_active_child { 600 } else { 500 }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            )
            .child(
                Icon::new(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px(13.))
                .text_color(c(parent_icon_fg)),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if group_id == NavGroupId::Settings && !this.expanded_groups.contains(&group_id) {
                    this.goto(default_target.clone());
                    this.drawer = false;
                    cx.notify();
                } else {
                    this.toggle_nav_group(group_id, cx);
                }
            }));

        let mut wrapper = div().flex().flex_col().gap(px(2.)).child(header_row);
        if expanded {
            let epoch = self.group_anim_epochs.get(&group_id).copied().unwrap_or(0);
            let sub_list = div()
                .ml(px(24.))
                .mr(px(10.))
                .pl(px(10.))
                .py(px(2.))
                .border_l_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(
                    group
                        .children
                        .iter()
                        .map(|child| self.nav_leaf_pill(child, false, true, cx)),
                );
            wrapper = wrapper.child(animate_subnav_reveal(
                sub_list,
                SharedString::from(format!("nav-sub-{}-{epoch}", group_id.as_key())),
                self.reduce_motion,
            ));
        }
        wrapper.into_any_element()
    }

    fn sidebar(&self, effective_collapsed: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let target_w = if effective_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let prev_w = if self.sidebar_prev_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };

        let mut main_list = div()
            .id("sidebar-nav-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(3.));

        let mut prev_section: Option<NavSection> = None;
        for node in self.nav.main_nodes() {
            let sec = node.section();
            if prev_section != Some(sec) {
                if prev_section.is_some() {
                    main_list = main_list.child(div().h(px(6.)));
                }
                if !effective_collapsed && let Some(heading) = sec.heading() {
                    main_list = main_list.child(
                        div().px(px(22.)).pt(px(2.)).pb(px(3.)).child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .line_height(scaled_rem(16.))
                                .text_color(c(p.text_tertiary))
                                .child(heading),
                        ),
                    );
                }
                prev_section = Some(sec);
            }
            main_list = main_list.child(match node {
                NavNode::Item(item) => self.nav_leaf_pill(item, effective_collapsed, false, cx),
                NavNode::Group(group) => self.nav_group_block(group, effective_collapsed, cx),
            });
        }

        // Pinned footer: Settings collapsible group + compact Gateway status pill (:3625 click-to-copy)
        let (_, port, gw_status) = self.gateway_endpoint_and_port();
        let gw_status_text = if self.gateway_copied {
            "已复制地址"
        } else {
            match gw_status {
                Status::Ok => "本地服务运行中",
                Status::Warn => "服务运行受限",
                Status::Error => "本地服务未连接",
                Status::Idle => "正在连接服务",
            }
        };
        let gw_pill_bg = if p.is_translucent() {
            c(p.canvas).opacity(if p.is_dark() { 0.45 } else { 0.68 })
        } else {
            c(p.surface_container_high)
        };
        let hover_bg = state_layer_hover(p, false);

        let gateway_pill = div()
            .id("footer-gateway-status-pill")
            .mx(px(10.))
            .h(px(34.))
            .px(px(if effective_collapsed { 0. } else { 12. }))
            .rounded_full()
            .bg(gw_pill_bg)
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .items_center()
            .when(effective_collapsed, |d| d.justify_center())
            .when(!effective_collapsed, |d| d.justify_between())
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(dot(p, gw_status))
                    .when(!effective_collapsed, |d| {
                        d.child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(if self.gateway_copied {
                                    p.ok
                                } else {
                                    p.text_primary
                                }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(gw_status_text),
                        )
                    }),
            )
            .when(!effective_collapsed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(mono(p.text_secondary, port, cx))
                        .child(
                            Icon::new(if self.gateway_copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            })
                            .size(px(12.))
                            .text_color(c(if self.gateway_copied {
                                p.ok
                            } else {
                                p.text_tertiary
                            })),
                        ),
                )
            })
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.copy_gateway_endpoint(cx);
            }));

        let mut footer = div()
            .flex_none()
            .pt(px(8.))
            .pb(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()).opacity(0.75))
            .flex()
            .flex_col()
            .gap(px(6.));

        for node in self.nav.footer_nodes() {
            footer = footer.child(match node {
                NavNode::Item(item) => self.nav_leaf_pill(item, effective_collapsed, false, cx),
                NavNode::Group(group) => self.nav_group_block(group, effective_collapsed, cx),
            });
        }
        footer = footer.child(gateway_pill);

        let rail = div()
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .child(main_list)
            .child(footer);

        animate_rail_width(
            rail,
            SharedString::from(format!("sidebar-rail-{}", self.sidebar_anim_epoch)),
            prev_w,
            target_w,
            self.reduce_motion,
        )
    }

    pub(super) fn page_header(&self, title: &str) -> Div {
        let p = self.palette();
        text(type_scale::H1, p.text_primary, title.to_string())
    }

    fn resolve_capability_plugin_id(&self, slot: &str) -> String {
        self.capabilities
            .iter()
            .find(|c| c.slot == slot)
            .map(|c| c.plugin_id.clone())
            .unwrap_or_default()
    }

    fn content(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(live) = &self.live {
            return match &self.page {
                PageId::Overview => self.live_overview(live, cx),
                PageId::Agents => self.live_agents(live, cx),
                PageId::Mcp => {
                    let pid = self.resolve_capability_plugin_id("mcp");
                    self.live_matrix(live, &pid, cx)
                }
                PageId::Skills => {
                    let pid = self.resolve_capability_plugin_id("skills");
                    self.live_matrix(live, &pid, cx)
                }
                PageId::Capability(plugin) => self.live_matrix(live, plugin, cx),
                PageId::Providers | PageId::Routing => self.live_models(live, cx),
                PageId::Gateway => self.live_gateway_bridge(live, cx),
                PageId::Usage | PageId::Requests | PageId::Logs => self.live_usage(live, cx),
                PageId::Plugins => self.live_plugins(live, cx),
                PageId::Settings(SettingsSection::Appearance) => self.live_appearance_settings(cx),
                PageId::Settings(section) => self.live_settings_section(live, *section, cx),
            };
        }
        if matches!(self.page, PageId::Settings(SettingsSection::Appearance)) {
            return self.live_appearance_settings(cx);
        }
        let content = demo_page(&self.page, self.drawer);
        debug_assert_eq!(
            content.layout(),
            template_for(&self.page, &self.capabilities),
            "page content must match template_for"
        );
        let title = title_for(&self.page, &self.nav);
        match content {
            PageContent::MasterDetail(md) => self.master_detail(&title, md, cx).into_any_element(),
            PageContent::GridCards(g) => self.grid_cards(&title, g, window, cx).into_any_element(),
            PageContent::FormSettings(f) => self.form_settings(&title, f, cx).into_any_element(),
            PageContent::Dashboard(d) => self.dashboard(&title, d, cx).into_any_element(),
            PageContent::Unsupported => self.unsupported(&title).into_any_element(),
        }
    }

    /// Compact Material 3 Appearance & Typography settings panel (`Settings -> 外观与字体`).
    ///
    /// Fits all 12 themes, 10 dynamic accents, 7 font schemes, live preview, text scale, and
    /// interface preferences cleanly inside a single `960×640` viewport without scrolling; fine
    /// per-family UI/Mono font pickers tuck cleanly inside a collapsible `自定义字体` drawer.
    #[inline(never)]
    pub(super) fn live_appearance_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let dark_preview = p.is_dark();

        let mode_options: Vec<String> = AppearanceMode::ALL
            .iter()
            .map(|m| m.label().to_string())
            .collect();
        let mode_idx = AppearanceMode::ALL
            .iter()
            .position(|&m| m == self.appearance_mode)
            .unwrap_or(1);

        // Card 1 body: 6×2 compact swatch grid showing all 12 curated themes simultaneously.
        let mut theme_grid = div().w_full().flex().flex_col().gap(px(8.));
        for row_presets in ThemePreset::ALL.chunks(6) {
            let mut row = div().w_full().flex().gap(px(8.));
            for &preset in row_presets {
                let active = self.theme_preset == preset;
                let (shell_rgb, canvas_rgb, pill_rgb) = preset.preview_colors(dark_preview);
                let preview_grad = preset.preview_gradient(dark_preview);
                let hover_bg = state_layer_hover(p, active);
                let mut swatch = div()
                    .h(px(22.))
                    .w_full()
                    .rounded(px(6.))
                    .p(px(2.5))
                    .border_1()
                    .border_color(c(p.hairline).opacity(0.6))
                    .flex()
                    .items_center()
                    .gap(px(3.));
                if let Some(grad) = preview_grad {
                    swatch = swatch.bg(linear_gradient(
                        grad.angle_deg,
                        linear_color_stop(c(grad.start_rgb), 0.0),
                        linear_color_stop(c(grad.end_rgb), 1.0),
                    ));
                } else {
                    swatch = swatch.bg(c(shell_rgb));
                }
                swatch = swatch
                    .child(div().w(px(14.)).h(px(6.)).rounded_full().bg(c(pill_rgb)))
                    .child(div().flex_1().h_full().rounded(px(4.)).bg(c(canvas_rgb)));

                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-theme-{}",
                            preset.as_key()
                        )))
                        .flex_1()
                        .min_w_0()
                        .p(px(6.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container)
                        })
                        .border_1()
                        .border_color(if active { c(p.accent) } else { c(p.hairline) })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(swatch)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(scaled_rem(12.))
                                        .font_weight(weight(if active { 600 } else { 500 }))
                                        .line_height(scaled_rem(15.))
                                        .text_color(c(if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(preset.label()),
                                )
                                .when(active, |d| {
                                    d.child(
                                        Icon::new(IconName::Check)
                                            .size(px(12.))
                                            .text_color(c(p.on_primary_container)),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.set_theme_preset(preset, window, cx);
                        })),
                );
            }
            theme_grid = theme_grid.child(row);
        }

        // Single-row 10 circular accent dots + active color tag.
        let mut accent_dots = div().flex().items_center().gap(px(5.));
        for &acc in AccentPreset::ALL {
            let active = self.accent == acc;
            accent_dots = accent_dots.child(
                div()
                    .id(SharedString::from(format!(
                        "settings-accent-{}",
                        acc.as_key()
                    )))
                    .size(px(20.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(c(acc.swatch()))
                    .when(active, |d| d.border_2().border_color(c(p.text_primary)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(active, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(10.))
                                .text_color(c(0xFFFFFF)),
                        )
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.set_accent(acc, window, cx);
                    })),
            );
        }
        accent_dots = accent_dots.child(
            div()
                .ml(px(3.))
                .px(px(7.))
                .py(px(1.))
                .rounded_full()
                .bg(c(p.surface_container_high))
                .text_size(scaled_rem(11.))
                .font_weight(weight(500))
                .text_color(c(p.text_secondary))
                .whitespace_nowrap()
                .child(self.accent.label()),
        );

        let scale_options: Vec<String> = TEXT_SCALE_STEPS
            .iter()
            .map(|&s| format_text_scale(s))
            .collect();
        let scale_idx = TEXT_SCALE_STEPS
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (*a - self.text_scale)
                    .abs()
                    .total_cmp(&(*b - self.text_scale).abs())
            })
            .map_or(1, |(i, _)| i);

        // Card 2 body: compact 4+3 grid for all 7 curated FontSchemes (preserving 1-click download).
        let mut font_scheme_grid = div().w_full().flex().flex_col().gap(px(7.));
        for row_schemes in fonts::FontScheme::ALL.chunks(4) {
            let mut row = div().w_full().flex().gap(px(8.));
            for &scheme in row_schemes {
                let active = scheme.matches(self.ui_font.as_deref(), self.mono_font.as_deref());
                let downloading = self.is_scheme_downloading(scheme);
                let needs_download =
                    font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts)
                        .is_ok_and(|list| !list.is_empty());
                let hover_bg = state_layer_hover(p, active);
                let ui_preview_family: SharedString = if font_store::is_font_installed(
                    &self.installed_fonts,
                    scheme.resolved_ui_font(),
                ) {
                    scheme.resolved_ui_font().into()
                } else {
                    fonts::default_ui_font().into()
                };
                let meta_tag = if downloading {
                    "下载中…"
                } else if needs_download {
                    "点击下载"
                } else if scheme.is_downloadable_scheme() {
                    "已就绪"
                } else {
                    "系统内置"
                };
                let trailing_icon: Option<AnyElement> = if active {
                    Some(
                        Icon::new(IconName::Check)
                            .size(px(13.))
                            .text_color(c(p.on_primary_container))
                            .into_any_element(),
                    )
                } else if downloading {
                    Some(
                        Icon::new(IconName::Loader)
                            .size(px(12.))
                            .text_color(c(p.accent_text))
                            .into_any_element(),
                    )
                } else if needs_download {
                    Some(
                        Icon::new(IconName::ArrowDown)
                            .size(px(12.))
                            .text_color(c(p.accent_text))
                            .into_any_element(),
                    )
                } else {
                    None
                };

                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-font-scheme-{}",
                            scheme.as_key()
                        )))
                        .flex_1()
                        .min_w_0()
                        .h(px(42.))
                        .px(px(8.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container)
                        })
                        .border_1()
                        .border_color(if active { c(p.accent) } else { c(p.hairline) })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_none()
                                .size(px(26.))
                                .rounded(px(7.))
                                .bg(if active {
                                    c(p.canvas).opacity(if p.is_dark() { 0.35 } else { 0.78 })
                                } else {
                                    c(p.surface_container_high)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(ui_preview_family)
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(600))
                                .text_color(c(if active {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                }))
                                .child("Aa"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .font_weight(weight(if active { 600 } else { 500 }))
                                        .line_height(scaled_rem(15.))
                                        .text_color(c(if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(scheme.label()),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(10.5))
                                        .line_height(scaled_rem(13.))
                                        .text_color(c(if active {
                                            p.on_primary_container
                                        } else if needs_download || downloading {
                                            p.accent_text
                                        } else {
                                            p.text_tertiary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(meta_tag),
                                ),
                        )
                        .when_some(trailing_icon, |d, ic| d.child(ic))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.select_font_scheme(scheme, window, cx);
                        })),
                );
            }
            // Keep the second 3-item row aligned on the same 4-column grid.
            for _ in row_schemes.len()..4 {
                row = row.child(div().flex_1().min_w_0());
            }
            font_scheme_grid = font_scheme_grid.child(row);
        }

        let custom_fonts_drawer: Option<Div> = if self.custom_fonts_expanded {
            let cur_ui_font = self.ui_font.as_deref().unwrap_or("");
            let visible_ui_presets =
                font_store::filter_visible_presets(fonts::UI_PRESETS, &self.installed_fonts);
            let mut ui_font_row = div().flex().flex_wrap().gap(px(6.));
            for (val, label, availability) in visible_ui_presets {
                let active = cur_ui_font == val;
                let downloading = !val.is_empty() && self.is_font_downloading(val);
                let downloadable_spec = match availability {
                    font_store::FontAvailability::Downloadable(spec) => Some(spec),
                    _ => None,
                };
                let hover_bg = state_layer_hover(p, active);
                let chip_family: SharedString = if val.is_empty() || downloadable_spec.is_some() {
                    fonts::default_ui_font().into()
                } else {
                    val.into()
                };
                let next_font = if val.is_empty() {
                    None
                } else {
                    Some(val.to_string())
                };
                ui_font_row = ui_font_row.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-ui-font-{}",
                            if val.is_empty() { "default" } else { val }
                        )))
                        .h(px(26.))
                        .px(px(10.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container_high)
                        })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when(downloading, |d| {
                            d.child(
                                Icon::new(IconName::Loader)
                                    .size(px(11.))
                                    .text_color(c(p.accent_text)),
                            )
                        })
                        .when(!downloading && downloadable_spec.is_some(), |d| {
                            d.child(
                                Icon::new(IconName::ArrowDown)
                                    .size(px(11.))
                                    .text_color(c(p.accent_text)),
                            )
                        })
                        .child(
                            div()
                                .font_family(chip_family)
                                .text_size(scaled_rem(11.5))
                                .font_weight(weight(if active { 600 } else { 400 }))
                                .text_color(c(if active {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                }))
                                .whitespace_nowrap()
                                .child(label),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.select_ui_font(next_font.clone(), window, cx);
                        })),
                );
            }

            let cur_mono_font = self.mono_font.as_deref().unwrap_or("");
            let visible_mono_presets =
                font_store::filter_visible_presets(fonts::MONO_PRESETS, &self.installed_fonts);
            let mut mono_font_row = div().flex().flex_wrap().gap(px(6.));
            for (val, label, availability) in visible_mono_presets {
                let active = cur_mono_font == val;
                let downloading = !val.is_empty() && self.is_font_downloading(val);
                let downloadable_spec = match availability {
                    font_store::FontAvailability::Downloadable(spec) => Some(spec),
                    _ => None,
                };
                let hover_bg = state_layer_hover(p, active);
                let chip_family: SharedString = if val.is_empty() || downloadable_spec.is_some() {
                    fonts::default_mono_font().into()
                } else {
                    val.into()
                };
                let next_font = if val.is_empty() {
                    None
                } else {
                    Some(val.to_string())
                };
                mono_font_row = mono_font_row.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-mono-font-{}",
                            if val.is_empty() { "default" } else { val }
                        )))
                        .h(px(26.))
                        .px(px(10.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container_high)
                        })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when(downloading, |d| {
                            d.child(
                                Icon::new(IconName::Loader)
                                    .size(px(11.))
                                    .text_color(c(p.accent_text)),
                            )
                        })
                        .when(!downloading && downloadable_spec.is_some(), |d| {
                            d.child(
                                Icon::new(IconName::ArrowDown)
                                    .size(px(11.))
                                    .text_color(c(p.accent_text)),
                            )
                        })
                        .child(
                            div()
                                .font_family(chip_family)
                                .text_size(scaled_rem(11.5))
                                .font_weight(weight(if active { 600 } else { 400 }))
                                .text_color(c(if active {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                }))
                                .whitespace_nowrap()
                                .child(label),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.select_mono_font(next_font.clone(), window, cx);
                        })),
                );
            }

            Some(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(text(type_scale::SUB, p.text_secondary, "界面字体"))
                            .child(ui_font_row),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(text(type_scale::SUB, p.text_secondary, "等宽字体"))
                            .child(mono_font_row),
                    ),
            )
        } else {
            None
        };

        let custom_toggle_hover = state_layer_hover(p, false);
        let custom_expanded = self.custom_fonts_expanded;

        let live_preview_strip = div()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .bg(c(p.surface_container))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(scaled_rem(12.5))
                    .font_weight(weight(500))
                    .text_color(c(p.text_primary))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child("Aa 简体中文 0123 · Ctrl/Cmd + / - / 0 随时缩放"),
            )
            .child(mono(p.accent_text, "http://127.0.0.1:3625/v1", cx).flex_none());

        let centered = div()
            .debug_selector(|| "appearance-page-content".to_string())
            .flex_shrink_0()
            .w_full()
            .max_w(px(860.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(12.))
            // Compact single-line page header
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(10.))
                            .child(text(type_scale::H1, p.text_primary, "外观与字体"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "主题风格、强调色、字体方案与界面偏好",
                            )),
                    ),
            )
            // Card 1: Theme polarity + 10 circular accent dots + 6×2 theme swatch grid
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(10.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                Icon::new(IconName::Palette)
                                                    .size(px(14.))
                                                    .text_color(c(p.text_secondary)),
                                            )
                                            .child(text(
                                                type_scale::GROUP,
                                                p.text_primary,
                                                "外观与配色",
                                            )),
                                    )
                                    .child(self.segmented(
                                        "settings-appearance-mode",
                                        &mode_options,
                                        mode_idx,
                                        |this, idx, window, cx| {
                                            if let Some(&mode) = AppearanceMode::ALL.get(idx) {
                                                this.set_appearance_mode(mode, window, cx);
                                            }
                                        },
                                        cx,
                                    )),
                            )
                            .child(accent_dots),
                    )
                    .child(theme_grid),
            )
            // Card 2: Scale + 4+3 font schemes + single-line live preview + collapsible custom fonts
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(9.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                Icon::new(IconName::ALargeSmall)
                                                    .size(px(14.))
                                                    .text_color(c(p.text_secondary)),
                                            )
                                            .child(text(
                                                type_scale::GROUP,
                                                p.text_primary,
                                                "字体与缩放",
                                            )),
                                    )
                                    .child(self.segmented(
                                        "settings-text-scale",
                                        &scale_options,
                                        scale_idx,
                                        |this, idx, window, cx| {
                                            if let Some(&scale) = TEXT_SCALE_STEPS.get(idx) {
                                                this.set_text_scale(scale, window, cx);
                                            }
                                        },
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .id("settings-toggle-custom-fonts")
                                    .h(px(26.))
                                    .px(px(10.))
                                    .rounded_full()
                                    .bg(c(p.surface_container_high))
                                    .hover(move |d| d.bg(custom_toggle_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        if custom_expanded {
                                            "收起自定义"
                                        } else {
                                            "自定义字体"
                                        },
                                    ))
                                    .child(
                                        Icon::new(if custom_expanded {
                                            IconName::ChevronUp
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .size(px(12.))
                                        .text_color(c(p.text_secondary)),
                                    )
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.custom_fonts_expanded = !this.custom_fonts_expanded;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(font_scheme_grid)
                    .when_some(self.font_download_error.clone(), |col, err| {
                        col.child(text(type_scale::SUB, p.error, err))
                    })
                    .child(live_preview_strip)
                    .when_some(custom_fonts_drawer, |col, drawer| col.child(drawer)),
            )
            // Card 3: Horizontal 2-column strip for interface preferences
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(10.))
                    .flex_row()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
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
                                    .child(text(type_scale::BODY, p.text_primary, "减弱界面动效"))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "关闭页面与浮层过渡动画",
                                    )),
                            )
                            .child(
                                Switch::new("settings-reduce-motion")
                                    .checked(self.reduce_motion)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.set_reduce_motion(*checked, cx);
                                    })),
                            ),
                    )
                    .child(div().w(px(1.)).h(px(28.)).bg(c(p.hairline)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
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
                                    .child(text(type_scale::BODY, p.text_primary, "隐私模式"))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "遮罩账号邮箱与敏感凭据标签",
                                    )),
                            )
                            .child(
                                Switch::new("settings-hide-accounts")
                                    .checked(self.hide_accounts)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.hide_accounts = *checked;
                                        this.persist_prefs();
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        self.padded()
            .child(
                scroll_column("live-appearance-scroll")
                    .pb(px(16.))
                    .child(centered),
            )
            .into_any_element()
    }

    pub(super) fn padded(&self) -> Div {
        div()
            .size_full()
            .max_w(px(size::CONTENT_MAX_W))
            .mx_auto()
            .pt(px(size::CONTENT_PAD.0))
            .px(px(size::CONTENT_PAD.1))
            .flex()
            .flex_col()
    }

    /// Connected segmented control with Material 3 tonal track and crisp state-layer hover.
    pub(super) fn segmented(
        &self,
        id: &str,
        options: &[String],
        selected: usize,
        on_select: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let mut track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.segment_track()));
        for (i, label) in options.iter().enumerate() {
            let active = i == selected;
            let f = on_select.clone();
            let fg = if active {
                p.on_primary_container
            } else {
                p.text_secondary
            };
            track = track.child(
                div()
                    .id(SharedString::from(format!("{id}-{i}")))
                    .h(px(28.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .cursor_pointer()
                    .when(active, |d| d.bg(c(p.primary_container)))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label.clone())
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        f(this, i, window, cx);
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }

    // ------------------------------------------------------------------ Template A: MasterDetail (Demo)

    fn master_detail(
        &self,
        title: &str,
        md: MasterDetailPage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let filters = self.segmented(
            "md-filter",
            &md.filters,
            self.filter,
            |this, i, _, _| this.filter = i,
            cx,
        );
        let mut list = div()
            .w(px(size::MASTER_LIST_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.surface_container))
            .border_r_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(type_scale::GROUP, p.text_primary, title.to_string()))
                            .child(text(type_scale::BODY, p.accent_text(), "+")),
                    )
                    .child(
                        div()
                            .h(px(32.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(c(p.surface_container_high))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                md.search_placeholder.clone(),
                            )),
                    )
                    .child(filters),
            )
            .child(hairline_h(p));
        for (i, row) in md.rows.iter().enumerate() {
            let selected = i == md.selected;
            list = list.child(
                div()
                    .h(px(size::MASTER_ROW_H))
                    .flex()
                    .when(selected, |d| d.bg(c(p.primary_container).opacity(0.65)))
                    .child(
                        div()
                            .w(px(size::SELECTED_BAR_W))
                            .h_full()
                            .when(selected, |d| d.bg(c(p.accent))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(12.))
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
                                    .child(
                                        text(type_scale::BODY, p.text_primary, row.title.clone())
                                            .font_weight(weight(500))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    )
                                    .child(
                                        text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            row.summary.clone(),
                                        )
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                    ),
                            )
                            .child(dot(p, row.status)),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .child(list)
            .child(self.detail(md.detail, cx))
    }

    fn detail(&self, d: Detail, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let header = div()
            .px(px(size::CONTENT_PAD.1))
            .pt(px(size::CONTENT_PAD.0))
            .pb(px(12.))
            .flex()
            .justify_between()
            .items_start()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(type_scale::H1, p.text_primary, d.title.clone()))
                    .child(mono(p.text_secondary, d.source.clone(), cx)),
            )
            .child(
                Switch::new("detail-enabled")
                    .checked(d.enabled)
                    .label("启用"),
            );
        let tabs = div()
            .px(px(size::CONTENT_PAD.1))
            .flex()
            .gap(px(24.))
            .border_b_1()
            .border_color(c(p.hairline))
            .children(d.tabs.iter().enumerate().map(|(i, t)| {
                div()
                    .pb(px(8.))
                    .when(i == 1, |x| x.border_b_2().border_color(c(p.accent)))
                    .child(text(
                        type_scale::BODY,
                        if i == 1 {
                            p.text_primary
                        } else {
                            p.text_secondary
                        },
                        t.clone(),
                    ))
            }));

        let scope = self.segmented(
            "agent-scope",
            &["全局默认".to_string(), "指定工具".to_string()],
            usize::from(self.targets_specific),
            |this, i, _, _| this.targets_specific = i == 1,
            cx,
        );
        let mut grid = div().flex().flex_wrap().gap(px(12.)).w(px(420.));
        for (i, (name, checked)) in self.agents.iter().enumerate() {
            grid = grid.child(
                div().w(px(120.)).child(
                    Checkbox::new(SharedString::from(format!("agent-{i}")))
                        .label(name.clone())
                        .checked(*checked)
                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                            if let Some(a) = this.agents.get_mut(i) {
                                a.1 = *v;
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        let mode = self.segmented(
            "load-mode",
            &["始终加载".to_string(), "按需加载".to_string()],
            usize::from(self.load_mode == LoadMode::Dynamic),
            |this, i, _, _| {
                this.load_mode = if i == 1 {
                    LoadMode::Dynamic
                } else {
                    LoadMode::Static
                };
            },
            cx,
        );

        let mut body = div()
            .id("detail-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(size::CONTENT_PAD.1))
            .py(px(size::SECTION_GAP))
            .flex()
            .flex_col()
            .gap(px(12.))
            .max_w(px(760.))
            .child(text(
                type_scale::GROUP,
                p.text_primary,
                "分配给哪些 AI 工具",
            ))
            .child(scope)
            .when(self.targets_specific, |b| b.child(grid))
            .child(div().py(px(12.)).child(hairline_h(p)))
            .child(text(type_scale::GROUP, p.text_primary, "加载方式"))
            .child(mode)
            .child(text(type_scale::SUB, p.text_secondary, d.load_hint.clone()));
        if !d.decl.is_empty() {
            body = body
                .child(div().py(px(12.)).child(hairline_h(p)))
                .child(text(type_scale::GROUP, p.text_primary, "扩展信息"))
                .children(d.decl.iter().map(|n| self.decl_node(n)));
        }
        let footer = div()
            .px(px(size::CONTENT_PAD.1))
            .py(px(12.))
            .flex()
            .justify_end()
            .gap(px(8.))
            .border_t_1()
            .border_color(c(p.hairline))
            .child(Button::new("cancel").label("取消").ghost())
            .child(Button::new("save").label("保存变更").primary());
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.canvas))
            .child(header)
            .child(tabs)
            .child(body)
            .child(footer)
    }

    fn decl_node(&self, node: &DeclNode) -> AnyElement {
        let p = self.palette();
        match decl_render(node) {
            DeclRender::KeyValue(label, value) => div()
                .w_full()
                .min_w_0()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(div().w(px(size::FORM_LABEL_W)).flex_none().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    label,
                )))
                .child(div().flex_1().min_w_0().child(text(
                    type_scale::BODY,
                    p.text_primary,
                    value,
                )))
                .into_any_element(),
            DeclRender::Table(columns, rows) => self.table(&columns, &rows).into_any_element(),
            DeclRender::Unsupported => div()
                .h(px(36.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_dashed()
                .border_color(c(p.hairline))
                .bg(c(p.surface_container))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "此区域需更新桌面端后显示",
                ))
                .into_any_element(),
            DeclRender::Other(label) => {
                text(type_scale::BODY, p.text_primary, label).into_any_element()
            }
        }
    }

    fn table(&self, columns: &[String], rows: &[Vec<String>]) -> impl IntoElement {
        let p = self.palette();
        let row = |cells: &[String], head: bool| {
            div()
                .h(px(size::TABLE_ROW_H))
                .flex()
                .items_center()
                .gap(px(12.))
                .border_b_1()
                .border_color(c(p.hairline))
                .children(cells.iter().map(move |cell| {
                    div().flex_1().min_w_0().overflow_hidden().child(
                        if head {
                            text(type_scale::SUB, p.text_secondary, cell.clone())
                        } else {
                            text(type_scale::BODY, p.text_primary, cell.clone())
                        }
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                }))
        };
        div()
            .flex()
            .flex_col()
            .child(row(columns, true))
            .children(rows.iter().map(move |r| row(r, false)))
    }

    // ------------------------------------------------------------------ Template B: GridCards (Demo)

    fn grid_cards(
        &self,
        title: &str,
        g: GridCardsPage,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let width = f32::from(window.viewport_size().width);
        let mut cols = grid_columns(width);
        let mut grid = div().flex().flex_wrap().gap(px(size::GRID_GAP));
        let sidebar = if self.sidebar_collapsed || sidebar_collapsed(width) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let drawer = if g.drawer.is_some() {
            size::DRAWER_W
        } else {
            0.
        };
        let avail = (width - sidebar - drawer - 2. * size::CONTENT_PAD.1 - 12.).max(320.);
        let card_w = |cols: usize| {
            ((avail - size::GRID_GAP * (cols as f32 - 1.)) / cols as f32).floor() - 1.
        };
        while cols > 1 && card_w(cols) < size::MIN_CARD_W {
            cols -= 1;
        }
        let card_w = card_w(cols);
        for (i, card) in g.cards.iter().enumerate() {
            grid = grid.child(self.card(i, card, card_w, cx));
        }
        let main = self
            .padded()
            .flex_1()
            .gap(px(14.))
            .child(page_header_bar(
                p,
                title.to_string(),
                None,
                Some(
                    Button::new("detect-all")
                        .label("全部检测")
                        .outline()
                        .compact()
                        .into_any_element(),
                ),
            ))
            .child(
                div()
                    .id("grid-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(28.))
                    .child(grid),
            );
        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(g.drawer, |d, drawer| d.child(self.drawer(drawer, cx)))
    }

    fn card(&self, i: usize, card: &Card, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let dims = ["模型", "MCP", "技能", "指令"];
        let hover_bg = state_layer_hover(p, false);
        div()
            .id(SharedString::from(format!("card-{i}")))
            .w(px(width))
            .px(px(18.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(size::CARD_RADIUS + 2.))
            .bg(c(p.surface_container))
            .border_1()
            .border_color(c(p.hairline))
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if this.page == PageId::Agents {
                    this.drawer = true;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, card.name.clone()))
                    .child(text(
                        type_scale::SUB,
                        status_color(p, card.status),
                        card.status_text.clone(),
                    )),
            )
            .child(
                mono(p.text_secondary, card.path.clone(), cx)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
            .when(self.page == PageId::Agents, |d| {
                d.child(div().flex().flex_wrap().gap(px(12.)).children(
                    dims.iter().enumerate().map(|(k, dim)| {
                        Checkbox::new(SharedString::from(format!("card-{i}-{k}")))
                            .label(*dim)
                            .checked(card.toggles[k])
                    }),
                ))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().truncate().child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        card.summary.clone(),
                    )))
                    .child(text(type_scale::SUB, p.accent_text(), card.action.clone()).flex_none()),
            )
    }

    fn drawer(&self, d: Drawer, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let panel = div()
            .w(px(size::DRAWER_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .justify_between()
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(text(type_scale::GROUP, p.text_primary, d.title.clone()))
                            .child(mono(p.text_secondary, d.subtitle.clone(), cx)),
                    )
                    .child(
                        div()
                            .id("close-drawer")
                            .cursor_pointer()
                            .child(text(type_scale::SUB, p.text_secondary, "关闭"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.drawer = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(text(type_scale::GROUP, p.text_primary, "同步开关与来源"))
                    .children(d.switches.iter().enumerate().map(|(i, (name, on, src))| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                Checkbox::new(SharedString::from(format!("sync-{i}"))).checked(*on),
                            )
                            .child(div().w(px(96.)).child(text(
                                type_scale::BODY,
                                p.text_primary,
                                name.clone(),
                            )))
                            .child(text(type_scale::SUB, p.text_secondary, src.clone()))
                    })),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex_1()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "变更预览（即将修改 2 个文件，并自动备份还原点）",
                    ))
                    .children(d.diff.iter().map(|(sign, line)| {
                        let (fg, bg) = match sign {
                            '+' => (p.ok, Some(c(p.ok).opacity(0.10))),
                            '-' => (p.error, Some(c(p.error).opacity(0.10))),
                            _ => (p.text_secondary, None),
                        };
                        div().px(px(6.)).when_some(bg, |d, bg| d.bg(bg)).child(mono(
                            fg,
                            format!("{sign} {line}"),
                            cx,
                        ))
                    })),
            )
            .child(
                div()
                    .p(px(16.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "历史备份（随时还原）",
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(Button::new("drawer-cancel").label("取消").ghost())
                            .child(Button::new("drawer-apply").label("应用同步").primary()),
                    ),
            );
        animate_sheet_enter(panel, "demo-agent-drawer", self.reduce_motion)
    }

    // ------------------------------------------------------------------ Template C: FormSettings (Demo)

    fn form_settings(
        &self,
        title: &str,
        f: FormSettingsPage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let mut form = div()
            .w_full()
            .max_w(px(size::FORM_MAX_W))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(size::SECTION_GAP))
            .child(self.page_header(title));
        for (gi, (group, rows)) in f.groups.iter().enumerate() {
            let mut g = div().flex().flex_col().child(
                div()
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(text(type_scale::GROUP, p.text_primary, group.clone())),
            );
            for (ri, row) in rows.iter().enumerate() {
                let id = format!("form-{gi}-{ri}");
                let control: AnyElement = match &row.control {
                    Control::Switch(on) => Switch::new(SharedString::from(id))
                        .checked(*on)
                        .into_any_element(),
                    Control::Segmented(opts, sel) => self
                        .segmented(&id, opts, *sel, |_, _, _, _| {}, cx)
                        .into_any_element(),
                    Control::Text(v) => mono(p.text_primary, v.clone(), cx).into_any_element(),
                };
                g = g.child(
                    div()
                        .py(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .child(div().w(px(size::FORM_LABEL_W)).child(text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    row.label.clone(),
                                )))
                                .child(control),
                        )
                        .child(div().pl(px(size::FORM_LABEL_W)).child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            row.help.clone(),
                        ))),
                );
            }
            form = form.child(g);
        }
        let sticky = (f.dirty > 0).then(|| {
            div()
                .h(px(size::STICKY_BAR_H))
                .w_full()
                .px(px(size::CONTENT_PAD.1))
                .flex()
                .items_center()
                .justify_between()
                .bg(c(p.elevated))
                .border_t_1()
                .border_color(c(p.hairline))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("有 {} 项未保存修改", f.dirty),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(Button::new("form-reset").label("重置").ghost())
                        .child(Button::new("form-save").label("保存").primary()),
                )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("form-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(px(size::CONTENT_PAD.0))
                    .pb(px(28.))
                    .px(px(size::CONTENT_PAD.1))
                    .child(form),
            )
            .children(sticky)
    }

    // ------------------------------------------------------------------ Template D: Dashboard (Demo)

    fn dashboard(&self, title: &str, d: DashboardPage, _cx: &App) -> impl IntoElement {
        let p = self.palette();
        let mut metrics = div()
            .flex()
            .py(px(8.))
            .border_b_1()
            .border_color(c(p.hairline));
        for (i, m) in d.metrics.iter().enumerate() {
            metrics = metrics.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(16.))
                    .when(i > 0, |x| x.border_l_1().border_color(c(p.hairline)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::SUB, p.text_secondary, m.label.clone()))
                    .child(text(type_scale::METRIC, p.text_primary, m.value.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(p, m.status))
                            .child(text(type_scale::SUB, p.text_secondary, m.note.clone())),
                    ),
            );
        }
        let max = d.series.iter().copied().fold(f64::MIN, f64::max).max(1.0);
        let chart_h = 140.;
        let bars = div()
            .h(px(chart_h))
            .flex()
            .items_end()
            .gap(px(6.))
            .border_b_1()
            .border_color(c(p.hairline))
            .children(d.series.iter().map(|v| {
                div()
                    .flex_1()
                    .h(px((v / max * f64::from(chart_h - 8.)) as f32))
                    .rounded_t(px(4.))
                    .bg(c(p.accent))
            }));
        self.padded()
            .id("dashboard-scroll")
            .overflow_y_scroll()
            .pb(px(28.))
            .gap(px(size::SECTION_GAP))
            .child(self.page_header(title))
            .child(metrics)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        d.chart_title.clone(),
                    ))
                    .child(bars),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, "最近请求"))
                    .child(self.table(&d.columns, &d.rows)),
            )
    }

    fn unsupported(&self, title: &str) -> impl IntoElement {
        let p = self.palette();
        self.padded()
            .gap(px(12.))
            .child(self.page_header(title))
            .child(text(
                type_scale::BODY,
                p.text_secondary,
                "此页面需要更新 ZenPie 客户端后查看。",
            ))
    }
}

impl Render for ShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.fonts_initialized {
            self.load_cached_fonts_once(cx);
        }
        if self.theme_sync_needed {
            self.sync_window_theme(window, cx);
        }
        if self.ota_hint_dismiss_pending {
            self.ensure_ota_dismiss_timer(cx);
        }
        let p = *self.palette();
        let width = f32::from(window.viewport_size().width);
        let effective_collapsed = self.sidebar_collapsed || sidebar_collapsed(width);
        let ui_font_family = cx.theme().font_family.clone();

        let mut root = div()
            .id("zenpie-shell-root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(ui_font_family)
            .text_color(c(p.text_primary));

        // Apply solid, translucent frosted, or translucent ambient linear-gradient shell chrome.
        if let Some(grad) = p.shell_gradient {
            root = root.bg(linear_gradient(
                grad.angle_deg,
                linear_color_stop(c(grad.start_rgb).opacity(grad.start_alpha), 0.0),
                linear_color_stop(c(grad.end_rgb).opacity(grad.end_alpha), 1.0),
            ));
        } else {
            root = root.bg(c(p.sidebar).opacity(p.shell_alpha));
        }

        let page_container = animate_page_enter(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .child(self.content(window, cx)),
            SharedString::from(format!(
                "page-enter-{}-{}",
                self.page.as_key(),
                self.page_transition_seq
            )),
            self.reduce_motion,
        );

        let workspace_sheet = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .pr(px(10.))
            .pb(px(10.))
            .flex()
            .child(
                div()
                    .size_full()
                    .rounded(px(size::SHEET_RADIUS))
                    .overflow_hidden()
                    .bg(c(p.canvas).opacity(p.canvas_alpha))
                    .border_1()
                    .border_color(c(p.hairline).opacity(if p.is_translucent() {
                        0.82
                    } else {
                        0.90
                    }))
                    .when(!p.is_dark(), |d| d.shadow_xs())
                    .flex()
                    .flex_col()
                    .when_some(self.remote_scope_banner(cx), |d, banner| d.child(banner))
                    .child(page_container),
            );

        root = root
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let ks = &ev.keystroke;
                let cmd_mod = if cfg!(target_os = "macos") {
                    ks.modifiers.platform
                } else {
                    ks.modifiers.control
                };
                if cmd_mod && ks.key.eq_ignore_ascii_case("k") {
                    this.appearance_menu_open = false;
                    this.scope_menu_open = false;
                    this.palette_open = !this.palette_open;
                    this.palette_query.clear();
                    this.palette_selected = 0;
                    this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                    cx.notify();
                    return;
                }
                if cmd_mod
                    && (ks.key == "=" || ks.key == "+" || ks.key_char.as_deref() == Some("+"))
                {
                    this.step_zoom(1, window, cx);
                    return;
                }
                if cmd_mod && ks.key == "-" {
                    this.step_zoom(-1, window, cx);
                    return;
                }
                if cmd_mod && ks.key == "0" {
                    this.set_text_scale(1.0, window, cx);
                    return;
                }
                if cmd_mod && ks.key.eq_ignore_ascii_case("b") {
                    this.toggle_sidebar_collapsed(cx);
                    return;
                }
                if ks.key == "escape" && !this.palette_open {
                    if this.appearance_menu_open || this.scope_menu_open {
                        this.appearance_menu_open = false;
                        this.scope_menu_open = false;
                        cx.notify();
                    }
                    return;
                }
                if !this.palette_open {
                    return;
                }
                let all = this.command_palette_items();
                let filtered = state::filter_palette_items(&this.palette_query, &all);
                match ks.key.as_str() {
                    "escape" => {
                        this.palette_open = false;
                        this.palette_query.clear();
                        cx.notify();
                    }
                    "up" => {
                        this.palette_selected = this.palette_selected.saturating_sub(1);
                        cx.notify();
                    }
                    "down" => {
                        if !filtered.is_empty() {
                            this.palette_selected =
                                (this.palette_selected + 1).min(filtered.len() - 1);
                        }
                        cx.notify();
                    }
                    "enter" => {
                        let idx = this.palette_selected.min(filtered.len().saturating_sub(1));
                        if let Some(item) = filtered.get(idx) {
                            this.execute_palette_action(item.action.clone(), window, cx);
                        }
                    }
                    "backspace" => {
                        this.palette_query.pop();
                        this.palette_selected = 0;
                        cx.notify();
                    }
                    _ => {
                        if !ks.modifiers.platform
                            && !ks.modifiers.control
                            && !ks.modifiers.alt
                            && let Some(ch) = &ks.key_char
                        {
                            this.palette_query.push_str(ch);
                            this.palette_selected = 0;
                            cx.notify();
                        }
                    }
                }
            }))
            .child(self.top_bar(effective_collapsed, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(self.sidebar(effective_collapsed, cx))
                    .child(workspace_sheet),
            )
            .when(self.scope_menu_open, |d| {
                d.child(self.scope_dropdown_overlay(cx))
            })
            .when(self.appearance_menu_open, |d| {
                d.child(self.appearance_popover_overlay(cx))
            })
            .when(self.palette_open, |d| {
                d.child(self.command_palette_overlay(cx))
            });

        if let Some(fh) = &self.focus_handle {
            root = root.track_focus(fh);
        }
        root
    }
}
